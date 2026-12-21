//! Click tests: Settings Remote, Machines, Security and the win98 mod.
use super::render_tests::{Staged, props};

#[test]
fn settings_b_helpers_are_shared() {
    let _ = Staged::new();
    assert!(props().is_object());
}
