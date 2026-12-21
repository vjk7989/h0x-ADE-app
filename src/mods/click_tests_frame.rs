//! Click tests: welcome, whatsnew, feedback, consent, account, palette, dialogs, context menus, Rust setup, signin, update pill, overlay.
use super::render_tests::{Staged, props};

#[test]
fn frame_helpers_are_shared() {
    let _ = Staged::new();
    assert!(props().is_object());
}
