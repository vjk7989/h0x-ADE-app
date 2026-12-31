use gpui::*;

actions!(h0x_ade, [Quit, Hide, HideOthers, ShowAll, Settings]);

pub fn init(cx: &mut App) {
    // Deferred: the window that sent the action can be updated again.
    cx.on_action(|_: &Quit, cx| cx.defer(quit));
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Settings, _| crate::mods::request(crate::mods::Request::Run { name: "app.settings".into(), args: serde_json::Value::Null }));
    cx.set_menus([Menu::new("Hyper-0x ADE").items([
        MenuItem::action("Settings", Settings),
        MenuItem::separator(),
        MenuItem::os_submenu("Services", SystemMenuType::Services),
        MenuItem::separator(),
        MenuItem::action("Hide Hyper-0x", Hide),
        MenuItem::action("Hide Others", HideOthers),
        MenuItem::action("Show All", ShowAll),
        MenuItem::separator(),
        MenuItem::action("Quit Hyper-0x", Quit),
    ])]);
}

/// The menu's Quit goes the way `app.quit` does.
fn quit(cx: &mut App) {
    if let Some(window) = cx.windows().into_iter().find_map(|w| w.downcast::<crate::window::AppWindow>())
        && window.update(cx, |this, window, cx| this.may_leave(None, true, window, cx)).is_ok_and(|go| !go)
    {
        return;
    }
    cx.quit();
}

pub fn action(name: &str) -> Option<Box<dyn Action>> {
    match name {
        "app.quit" => Some(Box::new(Quit)),
        "app.hide" => Some(Box::new(Hide)),
        "app.hide_others" => Some(Box::new(HideOthers)),
        "app.show_all" => Some(Box::new(ShowAll)),
        "app.settings" => Some(Box::new(Settings)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Action, OwnedMenuItem, TestAppContext};

    #[test]
    fn the_app_menu_items_run_their_actions() {
        let temp = std::env::temp_dir();
        let home = temp.join(format!("h0x-menu-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "macos::tests::app_menu_clicks", "--nocapture", "--test-threads=1"])
            .env("H0X_ADE_HOME", &home)
            .env("H0X_ADE_TEST_WINDOW", "app_menu_clicks")
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
    }

    /// Each item of the HyperOx menu, chosen: it carries the action its `app.*` command names
    /// (a key bound to the command does the same); Settings asks the window for Settings; Quit
    /// returns (the test platform doesn't quit); Hide, Hide Others and Show All reach the system
    /// (the test platform has none, so the call panics there: that panic is the proof).
    /// Alone in its own process: the request channel is process-wide.
    #[gpui::test]
    fn app_menu_clicks(cx: &mut TestAppContext) {
        if std::env::var("H0X_ADE_TEST_WINDOW").as_deref() != Ok("app_menu_clicks") {
            return;
        }
        cx.update(crate::mods::init);
        let requests = crate::mods::install_policy();
        cx.update(super::init);
        let menus = cx.update(|cx| cx.get_menus()).expect("the menu bar is set");
        assert_eq!(menus.len(), 1);
        assert_eq!(menus[0].name.as_ref(), "Hyper-0x ADE");
        let item = |label: &str| -> Box<dyn Action> {
            menus[0]
                .items
                .iter()
                .find_map(|i| match i {
                    OwnedMenuItem::Action { name, action, .. } if name == label => Some(action.boxed_clone()),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("no {label} item"))
        };
        for (label, command) in [("Settings", "app.settings"), ("Hide Hyper-0x", "app.hide"), ("Hide Others", "app.hide_others"), ("Show All", "app.show_all"), ("Quit Hyper-0x", "app.quit")] {
            assert!(item(label).partial_eq(super::action(command).unwrap().as_ref()), "{label} runs {command}");
        }
        for unknown in ["", "app.nope", "App.Quit", "app.quit "] {
            assert!(super::action(unknown).is_none(), "{unknown:?}");
        }

        cx.update(|cx| cx.dispatch_action(item("Settings").as_ref()));
        match requests.try_recv() {
            Ok(crate::mods::Request::Run { name, args }) => {
                assert_eq!(name, "app.settings");
                assert!(args.is_null());
            }
            _ => panic!("Settings asked the window for nothing"),
        }
        cx.update(|cx| cx.dispatch_action(item("Quit Hyper-0x").as_ref()));
        assert!(requests.try_recv().is_err(), "Quit is not a window request");

        for label in ["Hide Hyper-0x", "Hide Others", "Show All"] {
            let action = item(label);
            let reached = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cx.update(|cx| cx.dispatch_action(action.as_ref())))).is_err();
            assert!(reached, "{label} reaches the system");
        }
    }
}
