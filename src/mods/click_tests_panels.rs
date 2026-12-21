//! Click tests: tabs, spaces, agents panel, terminals, panes, sessions, workspaces, chrome, files, changes, todo, worktree, find bar, titlebar, menus.
use super::render_tests::{Staged, props};

#[test]
fn panels_helpers_are_shared() {
    let _ = Staged::new();
    assert!(props().is_object());
}
