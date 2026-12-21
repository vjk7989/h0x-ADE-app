//! Click tests: Settings Look, Profile, Agents, Alerts, 0x Modes, Mods, Updates, Info and the nav.
use super::render_tests::{Staged, props};

#[test]
fn settings_a_helpers_are_shared() {
    let _ = Staged::new();
    assert!(props().is_object());
}
