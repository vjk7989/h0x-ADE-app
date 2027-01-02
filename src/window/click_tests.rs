//! Click tests for the window's own controls (drawn in Rust, not by a mod):
//! each is pressed with pointer events where it is drawn, then its effect is
//! checked. Every window runs alone in a test process of its own (see
//! `tests::in_own_process`): it takes the app home and the request channel.

use super::OverlayKind;
use super::tests::{open_window, running_alone};
use crate::layout::{Align, Edge};
use crate::update::CoreInfo;
use gpui::{Bounds, Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point, px, size};
use serde_json::{Value, json};

/// The one mod every test draws: an 80 x 60 box.
const FIXTURE: &str = r#"import { View, div } from "gpui-kit";
export default class Fixture extends View { render() { return div().w(80).h(60); } }
"#;

/// Runs `window::click_tests::<name>` alone in a test process of its own, on a fresh app home.
fn in_own_process(name: &str) {
    let temp = if cfg!(target_os = "linux") { std::path::PathBuf::from("/var/tmp") } else { std::env::temp_dir() };
    let home = temp.join(format!("h0x-click-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("window::click_tests::{name}"), "--nocapture", "--test-threads=1"])
        .env("H0X_ADE_HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env_remove("H0X_CORE_SESSION")
        .env("H0X_ADE_TEST_WINDOW", name)
        .env("XDG_STATE_HOME", &home)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&home);
    let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && log.contains("1 passed"), "{log}");
}

fn none() -> Modifiers {
    Modifiers::default()
}

/// Lets the window settle, then draws a frame.
fn frame(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// The window at 1000 x 700 showing `layout`, with the fixture mod, drawn twice (floats and windows measure first).
fn open(cx: &mut TestAppContext, layout: Value) -> (Entity<super::AppWindow>, &mut VisualTestContext) {
    let (view, cx) = open_window(cx, "fixture", FIXTURE, layout);
    cx.simulate_resize(size(px(1000.0), px(700.0)));
    frame(cx);
    frame(cx);
    (view, cx)
}

/// A plain layout: one block, toasts drawn by the fixture.
fn plain() -> Value {
    json!({"id": "root", "type": "row", "toast": "fixture", "children": [{"id": "main", "type": "block", "content": {"mod": "fixture"}}]})
}

/// Where the window last laid out `id` (a node, `float:<id>` or `overlay:<id>`).
fn bounds_of(view: &Entity<super::AppWindow>, cx: &mut VisualTestContext, id: &str) -> Bounds<Pixels> {
    view.update(cx, |this, _| this.bounds.borrow().get(id).copied()).unwrap_or_else(|| panic!("{id} is not laid out"))
}

/// A left click the way a person makes one: the pointer moves there, then presses and releases.
fn click(cx: &mut VisualTestContext, at: Point<Pixels>) {
    press(cx, at, MouseButton::Left);
}

fn press(cx: &mut VisualTestContext, at: Point<Pixels>, button: MouseButton) {
    cx.simulate_mouse_move(at, None, none());
    cx.simulate_mouse_down(at, button, none());
    cx.simulate_mouse_up(at, button, none());
    cx.run_until_parked();
}

/// Every quad of the last frame, in window px: its bounds and its top-left corner radius.
fn quads(cx: &mut VisualTestContext) -> Vec<(Bounds<Pixels>, f32)> {
    cx.update(|window, _| {
        let scale = window.scale_factor();
        window
            .painted_quads()
            .into_iter()
            .map(|q| {
                let b = q.bounds;
                let origin = point(px(b.origin.x.0 / scale), px(b.origin.y.0 / scale));
                (Bounds::new(origin, size(px(b.size.width.0 / scale), px(b.size.height.0 / scale))), q.corner_radii.top_left.0 / scale)
            })
            .collect()
    })
}

fn zoom() -> f32 {
    crate::settings::zoom()
}

fn overlay_ids(view: &Entity<super::AppWindow>, cx: &mut VisualTestContext) -> Vec<String> {
    view.update(cx, |this, _| this.overlays.iter().map(|o| o.id.clone()).collect())
}

/// The titles of the toasts on screen.
fn toast_titles(view: &Entity<super::AppWindow>, cx: &mut VisualTestContext) -> Vec<String> {
    view.update(cx, |this, _| {
        this.overlays
            .iter()
            .filter(|o| o.kind == OverlayKind::Toast)
            .map(|o| this.copies.get(&o.slot).and_then(|c| c.inst.props.get("title")).and_then(Value::as_str).unwrap_or_default().to_owned())
            .collect()
    })
}

#[test]
fn the_stack_tab_strip_selects_the_pressed_tab() {
    in_own_process("stack_tabs");
}

/// `tab-<child>` (window.rs builtin_tabs): a press runs `layout.select` for that child; the
/// selected tab pressed again and the empty strip past the last tab change nothing.
#[gpui::test]
fn stack_tabs(cx: &mut TestAppContext) {
    if !running_alone("stack_tabs") {
        return;
    }
    let block = |id: &str, title: &str| json!({"id": id, "type": "block", "title": title, "content": {"mod": "fixture"}});
    let long = "A much longer second tab title, the longest a person might type";
    let layout = json!({"id": "root", "type": "row", "toast": "fixture", "children": [
        {"id": "stack", "type": "stack", "header": {"content": "tabs"}, "children": [block("one", "One"), block("two", long)]}
    ]});
    let (view, cx) = open(cx, layout);
    let active = |cx: &mut VisualTestContext| view.update(cx, |this, _| this.chrome.find("stack").and_then(|s| s.active_child()).map(|c| c.id.clone()));
    assert_eq!(active(cx).as_deref(), Some("one"));
    let stack = bounds_of(&view, cx, "stack");
    let y = stack.top() + px(15.0 * zoom());
    // Left to right along the strip until a press selects the second tab.
    let mut x = stack.left() + px(2.0);
    let mut second = None;
    while x < stack.right() {
        click(cx, point(x, y));
        if active(cx).as_deref() == Some("two") {
            second = Some(x);
            break;
        }
        x = x + px(6.0);
    }
    assert!(second.is_some(), "no press on the tab strip selected tab-two");
    assert!(view.update(cx, |this, _| this.chrome.find("two").is_some_and(|n| n.title.as_deref() == Some(long))));
    click(cx, point(stack.left() + px(4.0), y));
    assert_eq!(active(cx).as_deref(), Some("one"), "tab-one selects the first child again");
    click(cx, point(stack.left() + px(4.0), y));
    assert_eq!(active(cx).as_deref(), Some("one"), "the selected tab pressed twice stays selected");
    click(cx, point(stack.right() - px(4.0), y));
    assert_eq!(active(cx).as_deref(), Some("one"), "the strip past the last tab selects nothing");
    assert_eq!(toast_titles(&view, cx), Vec::<String>::new(), "no layout.select failed");
}

#[test]
fn the_split_separator_drag_resizes_the_blocks_beside_it() {
    in_own_process("separator_drag");
}

/// The separator between two blocks of a row (window.rs separator): a press, a move with the
/// button held and a release resize the left block by the move; the size stays inside the
/// 24 px minimum; a move with the button up ends the drag without resizing.
#[gpui::test]
fn separator_drag(cx: &mut TestAppContext) {
    if !running_alone("separator_drag") {
        return;
    }
    let layout = json!({"id": "root", "type": "row", "toast": "fixture", "children": [
        {"id": "left", "type": "block", "size": {"px": 300}, "content": {"mod": "fixture"}},
        {"id": "right", "type": "block", "content": {"mod": "fixture"}}
    ]});
    let (view, cx) = open(cx, layout);
    let width = |cx: &mut VisualTestContext| {
        view.update(cx, |this, _| match this.chrome.find("left").and_then(|n| n.size) {
            Some(super::Span::Px { px }) => px,
            _ => panic!("the left block lost its px size"),
        })
    };
    let dragging = |cx: &mut VisualTestContext| view.update(cx, |this, _| this.drag.is_some());
    let edge = |cx: &mut VisualTestContext| {
        let b = bounds_of(&view, cx, "left");
        point(b.right() - px(2.0), b.center().y)
    };

    let start = edge(cx);
    let left = bounds_of(&view, cx, "left").left();
    let to = start + point(px(100.0), px(0.0));
    cx.simulate_mouse_move(start, None, none());
    cx.simulate_mouse_down(start, MouseButton::Left, none());
    assert!(dragging(cx), "the press lands on the separator");
    cx.simulate_mouse_move(to, MouseButton::Left, none());
    cx.simulate_mouse_up(to, MouseButton::Left, none());
    frame(cx);
    assert!(!dragging(cx), "the release ends the drag");
    let want = f32::from(to.x - left) / zoom();
    assert!((width(cx) - want).abs() <= 1.0, "dragged to {want}, got {}", width(cx));

    // The button comes up outside the window: the next move ends the drag, nothing resizes.
    let before = width(cx);
    let start = edge(cx);
    cx.simulate_mouse_down(start, MouseButton::Left, none());
    cx.simulate_mouse_move(start - point(px(150.0), px(0.0)), None, none());
    assert!(!dragging(cx), "a move with no button held ends the drag");
    cx.simulate_mouse_move(start - point(px(150.0), px(0.0)), MouseButton::Left, none());
    cx.simulate_mouse_up(start - point(px(150.0), px(0.0)), MouseButton::Left, none());
    frame(cx);
    assert_eq!(width(cx), before, "no resize after the drag ended");

    // To 1 px inside the left block's left edge, past its minimum: the block keeps 24 px.
    let start = edge(cx);
    let to = point(bounds_of(&view, cx, "left").left() + px(1.0), start.y);
    cx.simulate_mouse_down(start, MouseButton::Left, none());
    cx.simulate_mouse_move(to, MouseButton::Left, none());
    cx.simulate_mouse_up(to, MouseButton::Left, none());
    frame(cx);
    assert_eq!(width(cx), 24.0, "the left block keeps its minimum");

    // To 1 px inside the right block's right edge, past its minimum: the right block keeps 24 px.
    let start = edge(cx);
    let to = point(bounds_of(&view, cx, "right").right() - px(1.0), start.y);
    cx.simulate_mouse_down(start, MouseButton::Left, none());
    cx.simulate_mouse_move(to, MouseButton::Left, none());
    cx.simulate_mouse_up(to, MouseButton::Left, none());
    frame(cx);
    let right = bounds_of(&view, cx, "right");
    assert!(f32::from(right.size.width) >= 24.0 * zoom() - 1.0, "the right block keeps its minimum: {right:?}");
}

#[test]
fn a_press_beside_a_dialog_or_popup_closes_it_unless_it_is_modal() {
    in_own_process("overlay_backdrop");
}

/// The overlay backdrop (window.rs render_overlays): a left press beside a dialog closes it, a
/// press inside it doesn't; a modal dialog stays; a popup closes on a left or right press beside it.
#[gpui::test]
fn overlay_backdrop(cx: &mut TestAppContext) {
    if !running_alone("overlay_backdrop") {
        return;
    }
    let (view, cx) = open(cx, plain());
    let show = |cx: &mut VisualTestContext, id: &str, spec: Value| {
        view.update_in(cx, |this, window, cx| this.open_overlay(id.into(), spec, window, cx));
        frame(cx);
        assert!(overlay_ids(&view, cx).iter().any(|o| o == id), "{id} opened");
    };
    let is_open = |cx: &mut VisualTestContext, id: &str| overlay_ids(&view, cx).iter().any(|o| o == id);
    let beside = point(px(20.0), px(20.0));
    let middle = point(px(500.0), px(350.0));
    let dialog = json!({"kind": "dialog", "mod": "fixture", "width": 300, "height": 200});

    show(cx, "dialog", dialog.clone());
    click(cx, middle);
    assert!(is_open(cx, "dialog"), "a press inside the dialog keeps it");
    click(cx, beside);
    assert!(!is_open(cx, "dialog"), "a press beside the dialog closes it");
    frame(cx);
    click(cx, beside);
    assert!(overlay_ids(&view, cx).is_empty(), "a second press beside it finds nothing to close");

    let mut modal = dialog;
    modal["modal"] = json!(true);
    show(cx, "modal", modal);
    click(cx, beside);
    assert!(is_open(cx, "modal"), "a modal dialog stays open");
    view.update_in(cx, |this, window, cx| this.close_overlay("modal", window, cx));
    frame(cx);

    for button in [MouseButton::Left, MouseButton::Right] {
        show(cx, "popup", json!({"kind": "popup", "mod": "fixture", "at": {"x": 100, "y": 100}, "width": 120, "height": 80}));
        press(cx, point(px(900.0), px(600.0)), button);
        assert!(!is_open(cx, "popup"), "a {button:?} press beside the popup closes it");
        frame(cx);
    }
}

#[test]
fn the_core_update_error_opens_updates_and_its_x_dismisses_it() {
    in_own_process("core_update_error");
}

/// `core-update-error` and `core-update-error-dismiss` (window.rs render_overlays): the message
/// opens Settings at Updates; the x hides that error; a second press there does nothing.
#[gpui::test]
fn core_update_error(cx: &mut TestAppContext) {
    if !running_alone("core_update_error") {
        return;
    }
    // Settings reads its files on std threads, which wake the window from outside the test scheduler.
    cx.executor().allow_parking();
    crate::update::set_for_test(None, CoreInfo { error: Some("disk full".into()), ..Default::default() });
    let (view, cx) = open(cx, plain());
    let viewport = cx.update(|window, _| window.viewport_size());
    let z = zoom();
    // The card: a `rounded_lg` (half a rem; the window's rem is the UI font size) box at the bottom right.
    let radius = cx.update(|window, _| f32::from(window.rem_size())) * 0.5;
    let card = |cx: &mut VisualTestContext| {
        quads(cx)
            .into_iter()
            .filter(|(b, r)| (r - radius).abs() < 1.0 && b.right() > viewport.width - px(64.0) && b.bottom() > viewport.height - px(96.0) && b.size.height >= px(24.0 * z))
            .map(|(b, _)| b)
            .max_by(|a, b| a.size.width.partial_cmp(&b.size.width).unwrap())
    };
    let shown = card(cx).expect("the core update error card is drawn");

    click(cx, point(shown.left() + px(12.0 * z + 16.0), shown.center().y));
    assert!(overlay_ids(&view, cx).iter().any(|o| o == "settings"), "the message opens Settings");
    view.update_in(cx, |this, window, cx| this.close_overlay("settings", window, cx));
    frame(cx);
    let shown = card(cx).expect("opening Settings keeps the card");

    let x = point(shown.right() - px(24.0 * z), shown.center().y);
    click(cx, x);
    assert_eq!(view.update(cx, |this, _| this.core_update_error_dismissed.clone()).as_deref(), Some("disk full"));
    frame(cx);
    assert!(card(cx).is_none(), "the x hides the card");
    click(cx, x);
    assert_eq!(view.update(cx, |this, _| this.core_update_error_dismissed.clone()).as_deref(), Some("disk full"));
    assert!(!overlay_ids(&view, cx).iter().any(|o| o == "settings"), "a second press where the card was opens nothing");
}

#[test]
fn the_blocker_notice_keeps_the_keyboard_where_it_is_and_catches_clicks_only_where_it_shows() {
    in_own_process("alert_slot");
}

/// The notice (window.rs poll) is loaded once the blocker was used, also later. Its place (render_overlays), top
/// right above dialogs: with nothing to show it catches no click; a press on its card neither reaches what is below nor moves the keyboard.
#[gpui::test]
fn alert_slot(cx: &mut TestAppContext) {
    if !running_alone("alert_slot") {
        return;
    }
    // Settings reads its files on std threads, which wake the window from outside the test scheduler.
    cx.executor().allow_parking();
    let (view, cx) = open(cx, plain());
    // Ten polls: it looks at every fifth. Whether the copy is there after them.
    let loads = |cx: &mut VisualTestContext| {
        for _ in 0..10 {
            view.update_in(cx, |this, window, cx| this.poll(window, cx));
        }
        frame(cx);
        frame(cx);
        view.update(cx, |this, _| this.alerts.as_ref().is_some_and(|copy| copy.root.is_some()))
    };
    let home = crate::mods::app_dir();
    let config = crate::mods::core_config();
    let decisions = home.join("state/h0x-core/default/extensions.json");
    for file in [&config, &decisions] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    }
    assert!(!loads(cx), "no config and no decision file: the blocker was never used");
    std::fs::write(&config, "telemetry = false\n").unwrap();
    assert!(!loads(cx), "a config without the switch");
    std::fs::write(&decisions, "{}").unwrap();
    assert!(loads(cx), "a decision file");
    std::fs::remove_file(&decisions).unwrap();
    view.update(cx, |this, _| this.alerts = None);
    assert!(!loads(cx), "neither again");
    // The switch is used while the app runs. Written as off: on, the copy would start a real h0x-core.
    std::fs::write(&config, "extension_hold = false\n").unwrap();
    assert!(loads(cx), "the switch in the config");
    let z = zoom();
    let on_card = point(px(1000.0 - 200.0 * z), px(58.0 * z));
    let below = point(px(1000.0 - 200.0 * z), px(240.0 * z));
    let dialog = |cx: &mut VisualTestContext| {
        view.update_in(cx, |this, window, cx| this.open_overlay("dialog".into(), json!({"kind": "dialog", "mod": "fixture", "width": 200, "height": 100}), window, cx));
        frame(cx);
    };
    let is_open = |cx: &mut VisualTestContext| overlay_ids(&view, cx).iter().any(|o| o == "dialog");

    dialog(cx);
    click(cx, on_card);
    assert!(!is_open(cx), "nothing on hold: the press reaches the backdrop");

    // The fixture's box stands in for the card.
    view.update_in(cx, |this, window, cx| {
        let copy = this.load(super::Instance { name: "fixture".into(), props: Value::Null }, window, cx);
        copy.root.as_ref().unwrap().update(cx, |root, cx| root.set_fit_content(true, cx));
        this.alerts = Some(copy);
        cx.notify();
    });
    frame(cx);
    dialog(cx);
    frame(cx);
    let keyboard = cx.update(|window, cx| window.focused(cx));
    click(cx, on_card);
    frame(cx);
    assert!(is_open(cx), "a press on the card stops there");
    assert_eq!(cx.update(|window, cx| window.focused(cx)), keyboard, "and leaves the keyboard");
    click(cx, below);
    assert!(!is_open(cx), "the card is only as high as what is in it");
}

/// The update pill's frame: 34 px high, at the bottom right.
fn pill(cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    let viewport = cx.update(|window, _| window.viewport_size());
    let z = zoom();
    quads(cx).into_iter().map(|(b, _)| b).find(|b| (f32::from(b.size.height) - 34.0 * z).abs() < 0.5 && b.bottom() > viewport.height - px(96.0) && b.right() > viewport.width - px(64.0))
}

#[test]
fn the_update_pill_restart_notes_and_x_each_do_their_part() {
    in_own_process("update_pill");
}

/// `update-restart`, `update-notes`, `update-dismiss` (window.rs render_update_pill), with an
/// app update said to be ready but none staged on disk: Restart reports that instead of quitting;
/// What changed opens Settings at Updates; the x hides the pill; a second press does nothing.
#[gpui::test]
fn update_pill(cx: &mut TestAppContext) {
    if !running_alone("update_pill") {
        return;
    }
    // Settings reads its files on std threads, which wake the window from outside the test scheduler.
    cx.executor().allow_parking();
    crate::update::set_for_test(Some("9.9.9".into()), CoreInfo::default());
    let (view, cx) = open(cx, plain());
    view.update(cx, |this, cx| {
        this.update_versions = (Some("9.9.9".into()), None);
        this.update_ready = super::AppWindow::update_label(&this.update_versions);
        cx.notify();
    });
    frame(cx);
    let z = zoom();
    let shown = pill(cx).expect("the update pill is drawn");
    let restart = quads(cx)
        .into_iter()
        .map(|(b, _)| b)
        .find(|b| (f32::from(b.size.height) - 24.0 * z).abs() < 0.5 && b.size.width > px(30.0 * z) && shown.contains(&b.center()))
        .expect("the Restart button is drawn in the pill");

    click(cx, restart.center());
    assert!(toast_titles(&view, cx).iter().any(|t| t == "app.update failed"), "Restart without a staged update says so: {:?}", toast_titles(&view, cx));
    frame(cx);
    assert!(pill(cx).is_some(), "the app keeps running and the pill stays");

    let shown = pill(cx).unwrap();
    let notes = point(shown.right() - px(44.0 * z), shown.center().y);
    click(cx, notes);
    assert!(overlay_ids(&view, cx).iter().any(|o| o == "settings"), "What changed opens Settings");
    view.update_in(cx, |this, window, cx| this.close_overlay("settings", window, cx));
    frame(cx);

    let shown = pill(cx).expect("the pill stays after What changed");
    let x = point(shown.right() - px(19.0 * z), shown.center().y);
    click(cx, x);
    assert_eq!(view.update(cx, |this, _| this.update_dismissed.clone()).as_deref(), Some("app:9.9.9"));
    frame(cx);
    assert!(pill(cx).is_none(), "the x hides the pill");
    let before = overlay_ids(&view, cx);
    click(cx, x);
    assert_eq!(overlay_ids(&view, cx), before, "a second press where the x was does nothing");
}

#[test]
fn a_waiting_core_is_announced_only_with_automatic_updates_off() {
    in_own_process("core_update_pill");
}

/// The update pill (window.rs update_versions, through the real `poll`): with automatic updates on the core goes in
/// by itself, so only an app update is announced; off, both are. A core being updated or owned by a package manager never is.
#[gpui::test]
fn core_update_pill(cx: &mut TestAppContext) {
    if !running_alone("core_update_pill") {
        return;
    }
    // Settings reads its files on std threads, which wake the window from outside the test scheduler.
    cx.executor().allow_parking();
    let (view, cx) = open(cx, plain());
    let waiting = CoreInfo { ready: Some("8.8.8".into()), ..Default::default() };
    let updating = CoreInfo { updating: true, ..waiting.clone() };
    let managed = CoreInfo { managed: Some("homebrew".into()), ..waiting.clone() };
    let failed = CoreInfo { error: Some("disk full".into()), ..waiting.clone() };
    let app = Some("9.9.9");
    let app_only = Some("Hyper-0x ADE 9.9.9 is ready");
    let core_only = Some("h0x-core 8.8.8 is ready");
    let both = Some("Hyper-0x ADE 9.9.9 and h0x-core 8.8.8 are ready");
    // In this order, in one window: the setting is turned on and off while the same core waits.
    for (step, (auto, app, core, label)) in [
        (true, None, &waiting, None),
        (false, None, &waiting, core_only),
        (true, None, &waiting, None),
        (false, None, &waiting, core_only),
        (false, app, &waiting, both),
        (true, app, &waiting, app_only),
        (false, None, &updating, None),
        (false, app, &updating, app_only),
        (true, app, &updating, app_only),
        (true, None, &updating, None),
        (false, app, &managed, app_only),
        (false, None, &managed, None),
        (true, app, &managed, app_only),
        (true, None, &managed, None),
        // A failed one is not tried again by itself: named, whatever the setting.
        (true, None, &failed, core_only),
        (true, app, &failed, both),
        (false, None, &failed, core_only),
    ]
    .into_iter()
    .enumerate()
    {
        let case = format!("step {step}: automatic {auto}, app {app:?}, core updating {}, managed {:?}", core.updating, core.managed);
        let core_told = label.is_some_and(|l| l.contains("h0x-core")).then(|| "8.8.8".to_owned());
        view.update_in(cx, |this, window, cx| {
            crate::update::set_auto(auto);
            crate::update::set_for_test(app.map(str::to_owned), core.clone());
            assert_eq!(super::AppWindow::update_versions(), (app.map(str::to_owned), core_told), "{case}");
            this.poll(window, cx);
            assert_eq!(this.update_ready.as_deref(), label, "{case}");
        });
        frame(cx);
        assert_eq!(pill(cx).is_some(), label.is_some(), "{case}: the pill");
    }
}

#[test]
fn after_an_update_what_changed_opens_updates_and_retires_the_pill() {
    in_own_process("updated_pill");
}

/// The pill after a finished update ("Updated to …", no app update waiting): no Restart, and What
/// changed opens Settings at Updates and retires the pill.
#[gpui::test]
fn updated_pill(cx: &mut TestAppContext) {
    if !running_alone("updated_pill") {
        return;
    }
    // Settings reads its files on std threads, which wake the window from outside the test scheduler.
    cx.executor().allow_parking();
    crate::update::set_for_test(None, CoreInfo::default());
    let (view, cx) = open(cx, plain());
    view.update(cx, |this, cx| {
        this.update_success = true;
        cx.notify();
    });
    frame(cx);
    let z = zoom();
    let shown = pill(cx).expect("the updated pill is drawn");
    let restart = quads(cx).into_iter().map(|(b, _)| b).any(|b| (f32::from(b.size.height) - 24.0 * z).abs() < 0.5 && b.size.width > px(30.0 * z) && shown.contains(&b.center()));
    assert!(!restart, "nothing to restart for");
    click(cx, point(shown.right() - px(44.0 * z), shown.center().y));
    assert!(overlay_ids(&view, cx).iter().any(|o| o == "settings"), "What changed opens Settings");
    assert!(!view.update(cx, |this, _| this.update_success), "the pill is retired");
    view.update_in(cx, |this, window, cx| this.close_overlay("settings", window, cx));
    frame(cx);
    assert!(pill(cx).is_none());
}

#[test]
fn the_updated_pill_waits_for_windows_and_dialogs_and_clears_the_commit_bar() {
    in_own_process("updated_pill_place");
}

/// "Updated to …" (window.rs render_update_pill): gone while a dialog or a framed window is open and back after it;
/// a bare window or a popup leaves it; with the Changes panel showing it ends above that panel's commit bar.
#[gpui::test]
fn updated_pill_place(cx: &mut TestAppContext) {
    if !running_alone("updated_pill_place") {
        return;
    }
    crate::update::set_for_test(None, CoreInfo::default());
    // The fixture stands in for the Changes panel.
    let layout = json!({"id": "root", "type": "row", "toast": "changes", "children": [{"id": "main", "type": "block", "content": {"mod": "changes"}}]});
    let (view, cx) = open_window(cx, "changes", FIXTURE, layout);
    cx.simulate_resize(size(px(1000.0), px(700.0)));
    view.update(cx, |this, cx| {
        this.update_success = true;
        cx.notify();
    });
    frame(cx);
    let z = zoom();
    let shown = |cx: &mut VisualTestContext| {
        frame(cx);
        quads(cx).into_iter().map(|(b, _)| b).find(|b| (f32::from(b.size.height) - 34.0 * z).abs() < 0.5 && b.right() > px(1000.0 - 64.0 * z))
    };
    // The commit bar: 10 of padding, 32 of button, 10 of padding and its line.
    let pill = shown(cx).expect("the pill is drawn");
    assert!(pill.bottom() <= px(700.0 - 53.0 * z), "{pill:?} covers the commit bar");
    for (kind, bare, hidden) in [("dialog", false, true), ("dialog", true, true), ("window", false, true), ("window", true, false), ("popup", false, false)] {
        let mut spec = json!({"kind": kind, "mod": "changes", "width": 200, "height": 150, "at": {"x": 40, "y": 40}});
        if bare {
            spec["frame"] = json!("none");
        }
        view.update_in(cx, |this, window, cx| this.open_overlay("over".into(), spec, window, cx));
        assert_eq!(shown(cx).is_none(), hidden, "{kind}, bare {bare}");
        view.update_in(cx, |this, window, cx| this.close_overlay("over", window, cx));
        assert!(shown(cx).is_some(), "back after the {kind}, bare {bare}");
    }
}

#[test]
fn the_98_start_screen_ends_with_its_layout_and_else_runs_to_its_end() {
    in_own_process("win98_boot");
}

/// The 98 start screen (mods/win98): left alone it closes after 3.4 s and opens the welcome; a layout change closes
/// it, also just before its end, and nothing opens later.
#[gpui::test]
fn win98_boot(cx: &mut TestAppContext) {
    if !running_alone("win98_boot") {
        return;
    }
    cx.executor().allow_parking();
    let (view, cx) = open(cx, plain());
    crate::mods::set_shared("win98.mute".into(), json!(true));
    let wait = |cx: &mut VisualTestContext, ms: u64| {
        for _ in 0..ms / 50 {
            cx.executor().advance_clock(std::time::Duration::from_millis(50));
            cx.run_until_parked();
        }
    };
    let boot = |cx: &mut VisualTestContext| {
        // As taskbar.js opens it.
        let spec = json!({"kind": "dialog", "mod": "win98", "frame": "none", "modal": true, "width": 1, "height": 1, "props": {"role": "dialog", "kind": "screen", "mode": "boot"}});
        view.update_in(cx, |this, window, cx| this.open_overlay("boot".into(), spec, window, cx));
        cx.run_until_parked();
    };
    boot(cx);
    wait(cx, 3300);
    assert_eq!(overlay_ids(&view, cx), ["boot"], "no layout change: it stays");
    wait(cx, 300);
    let welcome = overlay_ids(&view, cx);
    assert!(welcome.len() == 1 && welcome[0] != "boot", "its end opens the welcome: {welcome:?}");
    view.update_in(cx, |this, window, cx| this.close_overlay(&welcome[0], window, cx));
    // 3300 ms falls between the last look at the layout and the screen's own end.
    for at in [500, 3300] {
        crate::mods::set_shared("layout".into(), json!("test"));
        boot(cx);
        wait(cx, at);
        assert_eq!(overlay_ids(&view, cx), ["boot"], "{at} ms");
        crate::mods::set_shared("layout".into(), json!("main"));
        wait(cx, 300);
        assert!(overlay_ids(&view, cx).is_empty(), "changed at {at} ms: {:?}", overlay_ids(&view, cx));
        wait(cx, 4000);
        assert!(overlay_ids(&view, cx).is_empty(), "a timer outlived the screen changed at {at} ms: {:?}", overlay_ids(&view, cx));
    }
}

#[test]
fn a_pressed_mod_window_comes_to_the_front_and_a_drag_moves_it() {
    in_own_process("window_press");
}

/// A mod window (window/movable.rs render_window): a press raises it; a press and release in
/// place leaves it there; a drag moves it by the drag; a move with the button up ends the drag.
#[gpui::test]
fn window_press(cx: &mut TestAppContext) {
    if !running_alone("window_press") {
        return;
    }
    let (view, cx) = open(cx, plain());
    for (id, x, y) in [("w1", 40.0, 40.0), ("w2", 500.0, 300.0)] {
        let spec = json!({"kind": "window", "mod": "fixture", "width": 200, "height": 150, "at": {"x": x, "y": y}});
        view.update_in(cx, |this, window, cx| this.open_overlay(id.into(), spec, window, cx));
    }
    frame(cx);
    frame(cx);
    let place = |cx: &mut VisualTestContext, id: &str| view.update(cx, |this, _| this.overlays.iter().find(|o| o.id == id).and_then(|o| o.place));
    let pressed = |cx: &mut VisualTestContext| view.update(cx, |this, _| this.win_drag.is_some());
    assert_eq!(overlay_ids(&view, cx), ["w1", "w2"]);
    let at = bounds_of(&view, cx, "overlay:w1").center();

    click(cx, at);
    assert_eq!(overlay_ids(&view, cx), ["w2", "w1"], "the pressed window comes to the front");
    assert_eq!(place(cx, "w1"), Some(point(px(40.0), px(40.0))), "a press in place doesn't move it");
    assert!(!pressed(cx));

    let to = at + point(px(60.0), px(30.0));
    cx.simulate_mouse_down(at, MouseButton::Left, none());
    assert!(pressed(cx), "the press lands on the window");
    cx.simulate_mouse_move(to, MouseButton::Left, none());
    cx.simulate_mouse_up(to, MouseButton::Left, none());
    cx.run_until_parked();
    let moved = place(cx, "w1").expect("the dragged window has a place");
    assert!((f32::from(moved.x) - 100.0).abs() <= 0.5 && (f32::from(moved.y) - 70.0).abs() <= 0.5, "moved to {moved:?}");
    assert!(!pressed(cx));
    frame(cx);

    let at = bounds_of(&view, cx, "overlay:w1").center();
    cx.simulate_mouse_down(at, MouseButton::Left, none());
    cx.simulate_mouse_move(at + point(px(80.0), px(0.0)), None, none());
    assert!(!pressed(cx), "a move with no button held ends the drag");
    cx.simulate_mouse_up(at + point(px(80.0), px(0.0)), MouseButton::Left, none());
    cx.run_until_parked();
    assert_eq!(place(cx, "w1"), Some(moved), "no move after the drag ended");

    let other = bounds_of(&view, cx, "overlay:w2").center();
    click(cx, other);
    assert_eq!(overlay_ids(&view, cx), ["w1", "w2"], "pressing the other window raises it");
}

#[test]
fn a_floating_block_dragged_across_the_window_snaps_to_the_far_edge() {
    in_own_process("float_drag");
}

/// A floating block (window/floats.rs render_floats): a press and release in place is a click and
/// leaves it; a press, a move with the button held to the other side and a release snap it there.
#[gpui::test]
fn float_drag(cx: &mut TestAppContext) {
    if !running_alone("float_drag") {
        return;
    }
    let layout = json!({"id": "root", "type": "row", "toast": "fixture",
        "children": [{"id": "main", "type": "block", "content": {"mod": "fixture"}}],
        "floating": [{"id": "drawer", "content": {"mod": "fixture"}, "edge": "left"}]});
    let (view, cx) = open(cx, layout);
    let placement = |cx: &mut VisualTestContext| view.update(cx, |this, _| this.chrome.walk().iter().flat_map(|n| &n.floating).find(|f| f.id == "drawer").map(|f| (f.edge, f.align)));
    let start = placement(cx).expect("the layout has the drawer");
    assert_eq!(start.0, Edge::Left);
    let at = bounds_of(&view, cx, "float:drawer").center();
    let root = bounds_of(&view, cx, "root");

    click(cx, at);
    assert_eq!(placement(cx), Some(start), "a press in place is a click");
    assert!(view.update(cx, |this, _| this.float_drag.is_none()), "the release ends the press");

    let to = point(root.right() - px(30.0), root.center().y);
    cx.simulate_mouse_move(at, None, none());
    cx.simulate_mouse_down(at, MouseButton::Left, none());
    cx.simulate_mouse_move(at + point(px(10.0), px(0.0)), MouseButton::Left, none());
    cx.simulate_mouse_move(to, MouseButton::Left, none());
    cx.simulate_mouse_up(to, MouseButton::Left, none());
    cx.run_until_parked();
    assert_eq!(placement(cx), Some((Edge::Right, Align::Center)), "dropped at the right edge's middle");
    assert!(view.update(cx, |this, _| this.float_drag.is_none()));
}

#[test]
fn the_pane_grip_drags_a_pane_onto_another_and_swaps_them() {
    in_own_process("pane_grip");
}

/// The pane grip (window/pane_drag.rs pane_grip): it shows on the top strip of a pane in a tab
/// of two; a press and release in place moves nothing; a drag onto the other pane's middle swaps them.
#[gpui::test]
fn pane_grip(cx: &mut TestAppContext) {
    if !running_alone("pane_grip") {
        return;
    }
    let layout = json!({"id": "root", "type": "row", "toast": "fixture", "children": [{"id": "panes", "type": "block", "content": {"tab": "active"}}]});
    let (view, cx) = open(cx, layout);
    view.update(cx, |this, cx| {
        this.model.add_space("space", "space", "", crate::model::Tab::new("tab", "", "p1", "t1"));
        assert!(this.model.split("p1", crate::layout::Axis::Row, "p2", "t2"));
        cx.notify();
    });
    frame(cx);
    let panes = |cx: &mut VisualTestContext| {
        view.update(cx, |this, _| this.model.active_tab().map(|t| t.root.panes().iter().map(|n| n.id.clone()).collect::<Vec<_>>()).unwrap_or_default())
    };
    let dragging = |cx: &mut VisualTestContext| view.update(cx, |this, _| this.pane_drag.is_some());
    assert_eq!(panes(cx), ["p1", "p2"]);
    let (p1, p2) = (bounds_of(&view, cx, "p1"), bounds_of(&view, cx, "p2"));

    cx.simulate_mouse_move(point(p1.center().x, p1.top() + px(4.0)), None, none());
    cx.run_until_parked();
    assert_eq!(view.update(cx, |this, _| this.pane_grip_hover.clone()).as_deref(), Some("p1"), "the top strip shows p1's grip");
    let grip = point(p1.center().x, p1.top() + px(9.0 * zoom()));

    cx.simulate_mouse_move(grip, None, none());
    cx.simulate_mouse_down(grip, MouseButton::Left, none());
    assert!(dragging(cx), "the press lands on the grip");
    cx.simulate_mouse_up(grip, MouseButton::Left, none());
    cx.run_until_parked();
    assert!(!dragging(cx));
    assert_eq!(panes(cx), ["p1", "p2"], "a press in place moves nothing");

    cx.simulate_mouse_move(grip, None, none());
    cx.simulate_mouse_down(grip, MouseButton::Left, none());
    assert!(dragging(cx), "the grip is pressed again");
    cx.simulate_mouse_move(p2.center(), MouseButton::Left, none());
    cx.simulate_mouse_up(p2.center(), MouseButton::Left, none());
    cx.run_until_parked();
    assert!(!dragging(cx));
    assert_eq!(panes(cx), ["p2", "p1"], "dropped on p2's middle, the panes swap");
}

#[test]
fn a_press_on_a_window_drag_node_arms_the_window_move_and_a_release_disarms_it() {
    in_own_process("titlebar_press");
}

/// A `window_drag` node (window/titlebar.rs window_drag): a left press arms the window move at
/// the pointer, a move with the button up disarms it, a press elsewhere arms nothing. A right
/// press there is the system's window menu on Linux only. A double click (macOS here: the test
/// platform has no zoom elsewhere) disarms the move and hands the click to the system.
#[gpui::test]
fn titlebar_press(cx: &mut TestAppContext) {
    if !running_alone("titlebar_press") {
        return;
    }
    let layout = json!({"id": "root", "type": "column", "toast": "fixture", "children": [
        {"id": "bar", "type": "block", "size": {"px": 40}, "window_drag": true, "content": {"mod": "fixture"}},
        {"id": "body", "type": "block", "content": {"mod": "fixture"}}
    ]});
    let (view, cx) = open(cx, layout);
    let armed = |cx: &mut VisualTestContext| view.update(cx, |this, _| this.drag_from);
    let bar = bounds_of(&view, cx, "bar");
    let at = point(bar.center().x + px(200.0), bar.center().y);

    cx.simulate_mouse_move(at, None, none());
    cx.simulate_mouse_down(at, MouseButton::Left, none());
    assert_eq!(armed(cx), Some(at), "a press on the bar arms the window move");
    cx.simulate_mouse_move(at + point(px(2.0), px(0.0)), None, none());
    assert_eq!(armed(cx), None, "a move with no button held disarms it");
    cx.simulate_mouse_up(at, MouseButton::Left, none());

    let body = bounds_of(&view, cx, "body").center();
    cx.simulate_mouse_down(body, MouseButton::Left, none());
    assert_eq!(armed(cx), None, "a node without window_drag arms nothing");
    cx.simulate_mouse_up(body, MouseButton::Left, none());

    if cfg!(any(target_os = "macos", windows)) {
        press(cx, at, MouseButton::Right);
        assert_eq!(armed(cx), None, "a right press arms nothing");
    }

    #[cfg(target_os = "macos")]
    {
        cx.simulate_mouse_down(at, MouseButton::Left, none());
        assert_eq!(armed(cx), Some(at));
        cx.simulate_event(gpui::MouseDownEvent { position: at, modifiers: none(), button: MouseButton::Left, click_count: 2, first_mouse: false });
        assert_eq!(armed(cx), None, "a double click is the system's, not a move");
        cx.simulate_mouse_up(at, MouseButton::Left, none());
    }
}

#[test]
fn the_feedback_window_is_never_larger_than_the_app_and_cancel_closes_it() {
    in_own_process("feedback_size");
}

/// The feedback window (window.rs app.feedback, render_overlays): 680 x 650 where that fits, else
/// as large as the app's window, with Cancel in it.
#[gpui::test]
fn feedback_size(cx: &mut TestAppContext) {
    if !running_alone("feedback_size") {
        return;
    }
    let (view, cx) = open(cx, plain());
    let z = zoom();
    let near = |a: Pixels, b: f32| (f32::from(a) - b).abs() < 1.5;
    for (w, h) in [(1000.0, 700.0), (680.0, 650.0), (800.0, 500.0), (480.0, 320.0)] {
        cx.simulate_resize(size(px(w), px(h)));
        frame(cx);
        view.update_in(cx, |this, window, cx| this.run("app.feedback", json!({}), window, cx));
        for _ in 0..3 {
            frame(cx);
        }
        let ids = overlay_ids(&view, cx);
        assert_eq!(ids.len(), 1, "{w}x{h}: {ids:?}");
        let b = bounds_of(&view, cx, &format!("overlay:{}", ids[0]));
        assert!(near(b.size.width, w.min(680.0 * z)) && near(b.size.height, h.min(650.0 * z)), "{w}x{h}: {b:?}");
        assert!(b.left() >= px(-0.5) && b.top() >= px(-0.5) && b.right() <= px(w + 0.5) && b.bottom() <= px(h + 0.5), "{w}x{h}: {b:?}");
        // Bottom right, inside the 1 px border: Open issue, and Cancel 10 to its left.
        let shown = quads(cx);
        let button = |right: f32| {
            let bottom = f32::from(b.bottom()) - 1.0 - 16.0 * z;
            shown
                .iter()
                .map(|(b, _)| *b)
                .find(|q| near(q.right(), right) && near(q.bottom(), bottom) && q.size.width < px(200.0 * z))
                .unwrap_or_else(|| panic!("{w}x{h}: no button ends at {right}, {bottom} in {b:?}: {shown:?}"))
        };
        let send = button(f32::from(b.right()) - 1.0 - 24.0 * z);
        // Only Cancel is pressed: Open issue would open the browser.
        click(cx, button(f32::from(send.left()) - 10.0 * z).center());
        frame(cx);
        assert!(overlay_ids(&view, cx).is_empty(), "{w}x{h}: Cancel closes it");
    }
}

/// The confirm dialog as it was drawn; `detail` and `text` are none when there is no text.
struct Confirmed {
    dialog: Bounds<Pixels>,
    detail: Option<Bounds<Pixels>>,
    text: Option<Bounds<Pixels>>,
    tick: Option<Bounds<Pixels>>,
    buttons: Vec<Bounds<Pixels>>,
}

/// Opens the shipped confirm with `spec` and checks what is true of every one: the text, the box and
/// the buttons follow each other inside the dialog, and the dialog is inside the window.
fn confirmed(view: &Entity<super::AppWindow>, cx: &mut VisualTestContext, spec: Value, buttons: usize, case: &str) -> Confirmed {
    view.update_in(cx, |this, window, cx| {
        this.remove_overlay("ask", window, cx);
        this.open_overlay("ask".into(), spec, window, cx);
        assert_eq!(this.copies["overlay:ask"].error, None, "{case}");
    });
    for _ in 0..3 {
        frame(cx);
    }
    let c = confirm_drawn(cx);
    let window = cx.update(|window, _| window.viewport_size());
    assert_eq!(c.buttons.len(), buttons, "{case}: {:?}", c.buttons);
    let slack = px(0.6);
    let within = |inner: &Bounds<Pixels>, outer: &Bounds<Pixels>| {
        inner.left() >= outer.left() - slack && inner.right() <= outer.right() + slack && inner.top() >= outer.top() - slack && inner.bottom() <= outer.bottom() + slack
    };
    assert!(within(&c.dialog, &Bounds::new(point(px(0.0), px(0.0)), window)), "{case}: {:?} in {window:?}", c.dialog);
    let mut above = c.detail.map_or(c.dialog.top(), |d| d.bottom());
    for part in c.detail.iter().chain(&c.tick).chain(&c.buttons) {
        assert!(within(part, &c.dialog), "{case}: {part:?} in {:?}", c.dialog);
    }
    if let Some(tick) = c.tick {
        assert!(tick.top() >= above - slack, "{case}: the box {tick:?} is below {above:?}");
        above = tick.bottom();
    }
    for button in &c.buttons {
        assert!(button.top() >= above - slack, "{case}: {button:?} is below {above:?}");
    }
    for pair in c.buttons.windows(2) {
        assert!(pair[0].right() <= pair[1].left() + slack, "{case}: {pair:?}");
    }
    c
}

fn confirm_drawn(cx: &mut VisualTestContext) -> Confirmed {
    let (z, shown) = (zoom(), quads(cx));
    let near = |a: f32, b: f32| (a - b * z).abs() < 0.6;
    let all = |radius: f32| shown.iter().filter(move |(_, r)| near(*r, radius)).map(|(b, _)| *b).collect::<Vec<_>>();
    let mut buttons: Vec<_> = all(8.0).into_iter().filter(|b| near(b.size.height.into(), 32.0)).collect();
    buttons.sort_by(|a, b| a.left().partial_cmp(&b.left()).unwrap());
    buttons.dedup();
    Confirmed {
        dialog: all(8.0).into_iter().max_by(|a, b| a.size.width.partial_cmp(&b.size.width).unwrap()).expect("a dialog"),
        detail: all(3.0).first().copied(),
        text: all(5.0).first().copied(),
        tick: all(4.0).into_iter().find(|b| near(b.size.width.into(), 14.0) && near(b.size.height.into(), 14.0)),
        buttons,
    }
}

/// The shipped confirm; only its text and the text's frame get a background, so that they can be measured.
fn open_confirm(cx: &mut TestAppContext) -> (Entity<super::AppWindow>, &mut VisualTestContext) {
    let shipped = include_str!("../../defaults/mods/confirm/main.js");
    let text = ".child(p.detail ?? \"\")";
    assert_eq!(shipped.matches(text).count(), 1);
    let source = shipped.replace(text, ".rounded(3).bg(t.raised).child(div().rounded(5).bg(t.raised).child(p.detail ?? \"\"))");
    let (view, cx) = open_window(cx, "confirm", &source, json!({"id": "root", "type": "block", "content": {"agent": "focused"}}));
    cx.simulate_resize(size(px(1000.0), px(700.0)));
    frame(cx);
    (view, cx)
}

fn confirm_props(detail: Value, remember: bool) -> Value {
    json!({"title": "Close Hyper-0x ADE?", "detail": detail, "remember": remember, "buttons": [
        {"id": "close-all", "label": "Close all terminals", "primary": true, "command": {"name": "app.help"}},
        {"id": "keep-running", "label": "Keep them running", "command": {"name": "app.help"}}
    ]})
}

#[test]
fn a_confirmation_is_as_tall_as_its_text_and_a_long_text_scrolls() {
    in_own_process("confirm_text");
}

#[gpui::test]
fn confirm_text(cx: &mut TestAppContext) {
    if !running_alone("confirm_text") {
        return;
    }
    let (view, cx) = open_confirm(cx);
    let z = zoom();
    let tall = |b: Option<Bounds<Pixels>>| b.map_or(0.0, |b| f32::from(b.size.height));
    for remember in [false, true] {
        let mut show = |detail: Value, case: &str| {
            let spec = json!({"mod": "confirm", "kind": "dialog", "width": 460, "props": confirm_props(detail, remember)});
            let c = confirmed(&view, cx, spec, 3, case);
            assert_eq!(c.tick.is_some(), remember, "{case}");
            c
        };
        let one = show(json!("1 terminal is open."), "one line");
        let line = tall(one.text);
        assert!(line > 10.0 * z, "{:?}", one.text);
        assert!((tall(one.detail) - line).abs() < 0.6, "{:?} holds {:?}", one.detail, one.text);
        for (detail, lines) in [("a\nb\nc\nd\ne", 5.0), ("a\n\n\u{1f980} \u{5b57}", 3.0), ("C:\\Users\\me\\a\n\\\\server\\share\\b", 2.0)] {
            let c = show(json!(detail), detail);
            assert!((tall(c.text) - lines * line).abs() < 1.0 && (tall(c.detail) - tall(c.text)).abs() < 0.6, "{detail:?}: {:?} holds {:?}, one line is {line}", c.detail, c.text);
            assert!((f32::from(c.dialog.size.height - one.dialog.size.height) - (lines - 1.0) * line).abs() < 1.5, "{detail:?}: the dialog grows with the text");
        }
        // Wrapped, in the narrower dialog "Close space?" has.
        let wrapped = confirmed(&view, cx, json!({"mod": "confirm", "kind": "dialog", "width": 380, "props": {"title": "Close space?", "detail": "word ".repeat(40), "command": {"name": "app.help"}}}), 2, "wrapped");
        assert!(tall(wrapped.text) > 2.5 * line && (tall(wrapped.detail) - tall(wrapped.text)).abs() < 0.6, "{:?} holds {:?}", wrapped.detail, wrapped.text);
        let mut show = |detail: Value, case: &str| {
            confirmed(&view, cx, json!({"mod": "confirm", "kind": "dialog", "width": 460, "props": confirm_props(detail, remember)}), 3, case)
        };
        for empty in [json!(""), Value::Null] {
            let c = show(empty.clone(), "no text");
            assert!(c.dialog.size.height <= one.dialog.size.height + px(0.6), "{empty}: {:?}", c.dialog);
        }
        let long = show(json!("one more line\n".repeat(200)), "long");
        assert!((tall(long.detail) - 320.0 * z).abs() < 1.0, "{:?}", long.detail);
        assert!(tall(long.text) > 1000.0 * z, "{:?}", long.text);
        let at = long.detail.unwrap().center();
        cx.simulate_mouse_move(at, None, none());
        cx.simulate_event(gpui::ScrollWheelEvent { position: at, delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-100000.0))), ..Default::default() });
        frame(cx);
        let end = confirm_drawn(cx);
        assert!((end.text.unwrap().bottom() - end.detail.unwrap().bottom()).abs() < px(1.5), "the last line is reached: {:?} in {:?}", end.text, end.detail);
        assert_eq!((end.detail, end.buttons), (long.detail, long.buttons), "only the text moves");
    }
}

#[test]
fn a_confirmation_keeps_its_buttons_in_a_very_low_window_and_at_a_fixed_height() {
    in_own_process("confirm_low_window");
}

#[gpui::test]
fn confirm_low_window(cx: &mut TestAppContext) {
    if !running_alone("confirm_low_window") {
        return;
    }
    let (view, cx) = open_confirm(cx);
    let lines = "one more line\n".repeat(200);
    let session = |bin: &str| {
        json!({"mod": "confirm", "kind": "dialog", "width": 460, "height": 210, "props": {
            "title": "Delete session?",
            "detail": format!("\u{201c}Fix the login page\u{201d}. Remove from Hyper-0x hides it here; the agent keeps it. Delete completely moves its files to {bin}."),
            "buttons": [
                {"label": "Remove from Hyper-0x", "command": {"name": "app.help"}, "primary": true},
                {"label": "Delete completely", "command": {"name": "app.help"}}
            ]
        }})
    };
    for (w, h) in [(1000.0, 700.0), (500.0, 240.0)] {
        cx.simulate_resize(size(px(w), px(h)));
        frame(cx);
        for detail in ["", "1 terminal is open.", "a\nb\nc\nd\ne\nf\ng\nh", lines.as_str()] {
            for remember in [false, true] {
                let case = format!("{w}x{h} {} letters, box {remember}", detail.len());
                let c = confirmed(&view, cx, json!({"mod": "confirm", "kind": "dialog", "width": 460, "props": confirm_props(json!(detail), remember)}), 3, &case);
                assert!(detail.is_empty() || c.detail.is_some_and(|d| d.size.height > px(8.0)), "{case}: some text is left: {:?}", c.detail);
            }
        }
        for bin in ["the Trash", "the Recycle Bin or Trash on build-server-with-a-long-name"] {
            let case = format!("{w}x{h} a session, {bin}");
            let c = confirmed(&view, cx, session(bin), 3, &case);
            let (detail, text) = (c.detail.unwrap(), c.text.unwrap());
            assert!((detail.size.height - text.size.height).abs() < px(0.6), "{case}: all of the text shows: {detail:?} holds {text:?}");
        }
    }
}

#[test]
fn report_bug_pressed_again_keeps_the_report_being_written() {
    in_own_process("report_bug_twice");
}

/// "Report bug" stays in reach beside its own window (window.rs dispatch `app.feedback`): one window,
/// and a second press must not put an empty one in the place of the text and pictures already there.
#[gpui::test]
fn report_bug_twice(cx: &mut TestAppContext) {
    if !running_alone("report_bug_twice") {
        return;
    }
    let (view, cx) = open(cx, plain());
    let press = |cx: &mut VisualTestContext| {
        view.update_in(cx, |this, window, cx| this.dispatch("app.feedback", &json!({}), true, window, cx));
        frame(cx);
        overlay_ids(&view, cx)
    };
    let first = press(cx);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(press(cx), first, "the window with the text was replaced by an empty one");
}

/// Draws until `ready` answers: for work on a thread that the test executor does not run.
fn until<T>(cx: &mut VisualTestContext, what: &str, mut ready: impl FnMut(&mut VisualTestContext) -> Option<T>) -> T {
    let began = std::time::Instant::now();
    loop {
        frame(cx);
        if let Some(found) = ready(cx) {
            return found;
        }
        assert!(began.elapsed().as_secs() < 60, "{what}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// A build that sends reports, to a server here that takes the call and never answers: an upload
/// hangs until the connection is dropped.
fn silent_server() -> std::net::TcpListener {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    crate::analytics::TestApp::start(&crate::mods::app_dir(), &format!("https://{}", server.local_addr().unwrap()));
    server
}

fn upload(server: &std::net::TcpListener, cx: &mut VisualTestContext) -> std::net::TcpStream {
    until(cx, "no upload began", |_| server.accept().ok().map(|(stream, _)| stream))
}

fn report_window(view: &Entity<super::AppWindow>, cx: &mut VisualTestContext) -> Option<String> {
    view.update(cx, |this, _| this.overlays.iter().find(|o| o.key.as_deref() == Some("feedback")).map(|o| o.id.clone()))
}

/// Opens the bug report window with `message` in it; its id.
fn report_bug(view: &Entity<super::AppWindow>, cx: &mut VisualTestContext, message: &str) -> String {
    view.update_in(cx, |this, window, cx| this.run("app.feedback", json!({ "message": message }), window, cx));
    until(cx, "the report window has no buttons", |cx| report_buttons(view, cx).1);
    report_window(view, cx).unwrap()
}

/// The report window's last button (Send report; Done once it is sent) and Cancel, left of it.
fn report_buttons(view: &Entity<super::AppWindow>, cx: &mut VisualTestContext) -> (Option<Point<Pixels>>, Option<Point<Pixels>>) {
    let Some(id) = report_window(view, cx) else { return (None, None) };
    let Some(b) = view.update(cx, |this, _| this.bounds.borrow().get(&format!("overlay:{id}")).copied()) else { return (None, None) };
    let (z, shown) = (zoom(), quads(cx));
    let near = |a: Pixels, b: f32| (f32::from(a) - b).abs() < 1.5;
    let button = |right: f32| {
        let bottom = f32::from(b.bottom()) - 1.0 - 16.0 * z;
        shown.iter().map(|(q, _)| *q).find(|q| near(q.right(), right) && near(q.bottom(), bottom) && q.size.width < px(200.0 * z))
    };
    let last = button(f32::from(b.right()) - 1.0 - 24.0 * z);
    (last.map(|q| q.center()), last.and_then(|q| button(f32::from(q.left()) - 10.0 * z)).map(|q| q.center()))
}

/// The notices about bug reports since the last call.
fn report_notices() -> Vec<String> {
    crate::agent_install::take_toasts().iter().filter(|n| n["title"] == "Report a bug").map(|n| n["body"].as_str().unwrap().to_owned()).collect()
}

/// The files of the reports on the disk, by name.
fn reports() -> std::collections::BTreeMap<String, Value> {
    let folder = std::fs::read_dir(crate::mods::app_dir().join("reports")).into_iter().flatten().flatten();
    folder
        .filter_map(|f| Some((f.file_name().to_string_lossy().into_owned(), serde_json::from_str(&std::fs::read_to_string(f.path()).ok()?).ok()?)))
        .collect()
}

#[test]
fn a_report_window_closed_while_sending_leaves_one_notice_with_its_number() {
    in_own_process("report_closed");
}

/// Every way the window goes while the upload hangs (Cancel, Escape, another window in its place), and a press
/// beside it, which leaves it open: then the answer is in the window and there is no notice.
#[gpui::test]
fn report_closed(cx: &mut TestAppContext) {
    if !running_alone("report_closed") {
        return;
    }
    cx.executor().allow_parking();
    let server = silent_server();
    let (view, cx) = open(cx, plain());
    for way in ["cancel", "escape", "replaced", "beside"] {
        let id = report_bug(&view, cx, way);
        let send = report_buttons(&view, cx).0.unwrap();
        click(cx, send);
        // Pressed twice: one report.
        click(cx, send);
        let hangs = upload(&server, cx);
        match way {
            "cancel" => {
                let cancel = report_buttons(&view, cx).1.expect("Cancel stays while it is sent");
                click(cx, cancel);
            }
            "escape" => cx.simulate_keystrokes("escape"),
            "replaced" => view.update_in(cx, |this, window, cx| {
                let spec = json!({ "mod": "fixture", "kind": "window", "key": "feedback", "width": 300, "height": 200 });
                this.open_overlay("another".into(), spec, window, cx);
            }),
            _ => click(cx, point(px(5.0), px(5.0))),
        }
        frame(cx);
        let stays = way == "beside";
        assert_eq!(report_window(&view, cx).as_ref() == Some(&id), stays, "{way}");
        drop(hangs);
        if stays {
            until(cx, "the window does not say how it went", |cx| {
                let (done, cancel) = report_buttons(&view, cx);
                done.filter(|_| cancel.is_none())
            });
            assert_eq!(report_notices(), Vec::<String>::new(), "the window itself says it");
        } else {
            let mut said = until(cx, "no notice", |_| Some(report_notices()).filter(|n| !n.is_empty()));
            frame(cx);
            said.extend(report_notices());
            let files: Vec<String> = reports().into_keys().collect();
            assert_eq!((said.len(), files.len()), (1, 1), "{way}: {said:?} {files:?}");
            let number = files[0].trim_end_matches(".json").splitn(3, '-').nth(2).unwrap();
            assert_eq!(said[0], format!("Your bug report {number} is saved. It goes out when you are online."), "{way}");
        }
        assert_eq!(reports().into_values().map(|r| r["properties"]["text"].clone()).collect::<Vec<_>>(), [json!(way)]);
        if let Some(id) = report_window(&view, cx) {
            view.update_in(cx, |this, window, cx| this.close_overlay(&id, window, cx));
            frame(cx);
        }
        assert_eq!(report_notices(), Vec::<String>::new(), "{way}: closed after the answer");
        std::fs::remove_dir_all(crate::mods::app_dir().join("reports")).unwrap();
    }
    assert!(server.accept().is_err(), "one upload for each report");
}

#[test]
fn a_report_window_opened_again_during_an_upload_is_empty_and_spoils_nothing() {
    in_own_process("report_again");
}

/// The first report has a picture dropped on the window and hangs. The window that follows starts without text
/// and picture and clears the form's folder; what it sends is on the disk while the first is still on its way.
#[gpui::test]
fn report_again(cx: &mut TestAppContext) {
    use gpui::{ExternalPaths, FileDropEvent, InputEvent};
    if !running_alone("report_again") {
        return;
    }
    cx.executor().allow_parking();
    let server = silent_server();
    let (view, cx) = open(cx, plain());
    let shot = crate::mods::app_dir().join("Screen Shot 1.png");
    image::RgbImage::new(4, 4).save(&shot).unwrap();
    let pictures = || std::fs::read_dir(crate::mods::app_dir().join("data").join("frame-feedback")).map_or(0, |d| d.flatten().filter(|f| f.file_name().to_string_lossy().starts_with("shot-")).count());

    report_bug(&view, cx, "first words");
    let position = point(px(500.0), px(350.0));
    cx.update(|window, cx| {
        window.dispatch_event(FileDropEvent::Entered { position, paths: ExternalPaths([shot.clone()].into_iter().collect()) }.to_platform_input(), cx);
        window.draw(cx).clear(cx);
        window.dispatch_event(FileDropEvent::Submit { position }.to_platform_input(), cx);
    });
    frame(cx);
    assert_eq!(pictures(), 1, "the dropped picture is in the form");
    let send = report_buttons(&view, cx).0.unwrap();
    click(cx, send);
    let first = upload(&server, cx);
    cx.simulate_keystrokes("escape");
    frame(cx);
    assert_eq!(report_window(&view, cx), None);

    report_bug(&view, cx, "");
    assert_eq!(pictures(), 0, "the new window starts without pictures");
    let send = report_buttons(&view, cx).0.unwrap();
    click(cx, send);
    frame(cx);
    assert_eq!(reports().keys().filter(|n| !n.contains(".p")).count(), 1, "nothing to send in the new window");
    // Into the message again: a press on Send may take the cursor.
    let window = report_window(&view, cx).unwrap();
    let b = bounds_of(&view, cx, &format!("overlay:{window}"));
    click(cx, point(b.center().x, b.top() + px(150.0 * zoom())));
    cx.simulate_input("second words");
    frame(cx);
    click(cx, send);
    let files = until(cx, "the second report is not on the disk", |_| Some(reports()).filter(|r| r.len() == 3));
    let words = |said: &str| files.iter().find(|(_, r)| r["properties"]["text"] == said).unwrap_or_else(|| panic!("{said}: {:?}", files.keys()));
    let (name, report) = words("first words");
    assert_eq!(report["properties"]["images"], 1);
    let picture = &files[&name.replace(".json", ".p1.json")]["properties"];
    assert!(picture["of"] == 1 && picture["image"].as_str().unwrap().len() > 100, "{picture}");
    assert_eq!(words("second words").1["properties"]["images"], 0);

    drop(first);
    let second = upload(&server, cx);
    let said = until(cx, "no notice", |_| Some(report_notices()).filter(|n| !n.is_empty()));
    let number = name.trim_end_matches(".json").splitn(3, '-').nth(2).unwrap();
    assert!(said.len() == 1 && said[0].contains(number), "{number}: {said:?}");
    drop(second);
    until(cx, "the window does not say how it went", |cx| {
        let (done, cancel) = report_buttons(&view, cx);
        done.filter(|_| cancel.is_none())
    });
    assert_eq!(report_notices(), Vec::<String>::new());
}
