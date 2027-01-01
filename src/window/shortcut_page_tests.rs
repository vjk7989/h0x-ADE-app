
// Settings > Keyboard, clicked and typed into in a real window. Helpers: voice_tests.rs, which this follows.

/// The keys page as `voice_control_at` wants it: which id the pointer is over, and what was drawn.
const WATCHED_KEYS_PAGE: &str = r##"
{
  const realList = keysList;
  keysList = (page, t) => {
    const proto = Object.getPrototypeOf(div());
    const id = proto.id, child = proto.child;
    const page_ = { ids: [], texts: [], recording: false };
    proto.id = function (name, ...rest) {
      page_.ids.push(name);
      return id.call(this, name, ...rest).on_hover((over) => { if (over) setShared("test.at", name); });
    };
    proto.child = function (value, ...rest) {
      if (typeof value === "string") page_.texts.push(value);
      return child.call(this, value, ...rest);
    };
    try {
      const out = realList(page, t);
      page_.recording = Boolean(page.recording);
      setShared("test.page", page_);
      return out;
    } finally {
      proto.id = id;
      proto.child = child;
    }
  };
}
"##;

fn open_keys_settings(cx: &mut gpui::TestAppContext) -> (gpui::Entity<super::AppWindow>, &mut gpui::VisualTestContext) {
    use serde_json::json;
    let (view, cx) = open_window(cx, "unused", UNUSED_MOD, json!({"id": "root", "type": "block", "content": {"mod": "unused"}}));
    let file = crate::mods::frame_dir().join("settings/keys.js");
    let shipped = std::fs::read_to_string(&file).unwrap();
    let watched = shipped
        .replace("import { keysPage, keysCheck, keysChange }", "import { setShared, keysPage, keysCheck, keysChange }")
        .replace("export function keysList(", "export let keysList = function (")
        .replace("keysList = function (page, t) {", "keysList = function keysList(page, t) {");
    assert_ne!(shipped, watched);
    std::fs::write(&file, watched + WATCHED_KEYS_PAGE).unwrap();
    cx.executor().allow_parking();
    let hash = crate::mods::content_hash(&crate::mods::frame_dir().join("settings"));
    cx.simulate_resize(gpui::size(gpui::px(1200.0), gpui::px(900.0)));
    cx.update(|window, cx| {
        window.activate_window();
        view.update(cx, |this, cx| {
            this.write_person(|p| {
                p.mods.insert("frame-settings".into(), crate::settings::ModChoice { hash, allow: true });
            }, window, cx);
            this.reload_config(window, cx);
            let reply = this.run_as("app.settings", json!({"section": "keyboard"}), true, window, cx);
            assert!(reply.get("error").is_none(), "{reply}");
        });
    });
    voice_page_settles(cx);
    let errors = view.update(cx, |this, _| this.copies.values().filter_map(|c| c.error.clone()).collect::<Vec<_>>());
    assert!(errors.is_empty(), "{errors:?}");
    (view, cx)
}

/// The rows are long: the search leaves the one a test works on.
fn search_keys(words: &str, cx: &mut gpui::VisualTestContext) {
    // The field sits above the first group; find it by clicking the page's top text box.
    let at = voice_control_at("st-keys-search", cx);
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a backspace" } else { "ctrl-a backspace" });
    cx.simulate_input(words);
    voice_page_settles(cx);
}

fn saved_keys() -> serde_json::Value {
    let text = std::fs::read_to_string(crate::settings::path()).unwrap();
    serde_json::from_str::<serde_json::Value>(&text).unwrap()["keys"].take()
}

fn bound_to(keys: &str, cx: &mut gpui::VisualTestContext) -> Option<String> {
    cx.update(|_, cx| {
        let context = [gpui::KeyContext::parse("HyperOx").unwrap()];
        let (found, _) = cx.key_bindings().borrow().bindings_for_input(&[gpui::Keystroke::parse(keys).unwrap()], &context);
        found.first().and_then(|b| b.action().as_any().downcast_ref::<gpui_shell::action::ShellAction>().map(|a| a.id().to_owned()))
    })
}

#[test]
fn the_keyboard_page_changes_turns_off_and_resets_shortcuts() {
    in_own_process("keys_page");
}

#[gpui::test]
fn keys_page(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("keys_page") { return; }
    let (view, cx) = open_keys_settings(cx);
    let main = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
    let shipped = crate::keys::listing().into_iter().find(|(s, _, a)| s == "global" && a == "tab.new").expect("a shipped key for a new tab").1;
    let keys_file = std::fs::read_to_string(crate::keys::path()).unwrap();
    assert_eq!(bound_to(&shipped, cx).as_deref(), Some("tab.new"));

    search_keys("new tab", cx);
    let field = "st-key-global-tab.new-0";
    assert!(voice_page_has("ids", field) && !voice_page_has("ids", "st-keyreset-global-tab.new") && !voice_page_has("ids", "st-keys-reset-all"), "{}", voice_page());

    // Escape leaves it as it was; a plain letter is refused; a bound key does not run.
    click_voice_control(field, cx);
    cx.simulate_keystrokes("m");
    voice_page_settles(cx);
    assert!(voice_page()["recording"] == true && voice_page().to_string().contains("for typing"), "{}", voice_page());
    cx.simulate_keystrokes("escape");
    voice_page_settles(cx);
    assert!(voice_page()["recording"] == false && saved_keys().is_null(), "{}", voice_page());
    assert!(view.update(cx, |this, _| this.overlays.iter().any(|o| o.id == "settings")), "Settings stays open");

    // A free key: saved, bound at once, the old one the program's.
    click_voice_control(field, cx);
    cx.simulate_keystrokes("alt-f8");
    voice_page_settles(cx);
    voice_page_settles(cx);
    assert_eq!(saved_keys(), json!({"global": {shipped.as_str(): "off", "alt-f8": "tab.new"}}));
    assert_eq!((bound_to("alt-f8", cx).as_deref(), bound_to(&shipped, cx)), (Some("tab.new"), None));
    assert!(voice_page_has("ids", "st-keyreset-global-tab.new") && voice_page_has("texts", "alt-f8"), "{}", voice_page());

    // Another command's key: asked first; Cancel writes nothing.
    let taken = format!("{main}-shift-p");
    let before = saved_keys();
    click_voice_control(field, cx);
    cx.simulate_keystrokes(&taken);
    voice_page_settles(cx);
    assert!(voice_page().to_string().contains("is already used by Command palette."), "{}", voice_page());
    assert!(view.update(cx, |this, _| !this.overlays.iter().any(|o| o.id == "palette")));
    click_voice_control("st-keys-cancel", cx);
    assert_eq!(saved_keys(), before);
    click_voice_control(field, cx);
    cx.simulate_keystrokes(&taken);
    voice_page_settles(cx);
    click_voice_control("st-keys-use", cx);
    voice_page_settles(cx);
    assert_eq!(bound_to(&taken, cx).as_deref(), Some("tab.new"));
    assert!(voice_page().to_string().contains(&format!("Command palette no longer has {taken}.")), "{}", voice_page());

    // Reset gives the row its own key back, and the other command its.
    click_voice_control("st-keyreset-global-tab.new", cx);
    voice_page_settles(cx);
    assert_eq!((saved_keys(), bound_to(&shipped, cx).as_deref(), bound_to(&taken, cx).as_deref()), (json!(null), Some("tab.new"), Some("app.palette")));

    click_voice_control("st-keyoff-global-tab.new-0", cx);
    voice_page_settles(cx);
    assert_eq!((saved_keys(), bound_to(&shipped, cx)), (json!({"global": {shipped.as_str(): "off"}}), None));
    assert!(voice_page_has("texts", "Off"), "{}", voice_page());

    // Reset all asks first.
    click_voice_control("st-keys-reset-all", cx);
    click_voice_control("st-keys-reset-no", cx);
    assert_ne!(saved_keys(), json!(null));
    click_voice_control("st-keys-reset-all", cx);
    click_voice_control("st-keys-reset-yes", cx);
    voice_page_settles(cx);
    assert_eq!((saved_keys(), bound_to(&shipped, cx).as_deref()), (json!(null), Some("tab.new")));
    assert_eq!(std::fs::read_to_string(crate::keys::path()).unwrap(), keys_file, "keys.json is never written");

    // The app's reset clears the changes too.
    click_voice_control("st-keyoff-global-tab.new-0", cx);
    voice_page_settles(cx);
    cx.simulate_keystrokes(crate::keys::ESCAPE_HATCH);
    voice_page_settles(cx);
    assert_eq!((saved_keys(), bound_to(&shipped, cx).as_deref()), (json!(null), Some("tab.new")));
}
