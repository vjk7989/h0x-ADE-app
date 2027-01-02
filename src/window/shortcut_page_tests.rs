
// Settings > Keyboard, clicked and typed into in a real window. Helpers: voice_tests.rs, which this follows.

/// The keys page as `voice_control_at` wants it: which id the pointer is over, and what was drawn.
const WATCHED_KEYS_PAGE: &str = r##"
{
  const realList = keysList;
  keysList = (page, t) => {
    const proto = Object.getPrototypeOf(div());
    const id = proto.id, child = proto.child;
    const page_ = { ids: [], texts: [], recording: false, error: page.error ?? null };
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
    // `test.meanwhile`: settings.json as somebody else writes it between the page's reading and its writing.
    let main = crate::mods::frame_dir().join("settings/main.js");
    let shipped = std::fs::read_to_string(&main).unwrap();
    let watched = shipped.replace("await writeTextFile(this.file(), JSON.stringify(next", r#"if (shared("test.meanwhile")) await writeTextFile(this.file(), shared("test.meanwhile"), this.raw);
          await writeTextFile(this.file(), JSON.stringify(next"#);
    assert_ne!(shipped, watched);
    std::fs::write(&main, watched).unwrap();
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
    voice_page_draws(None, cx);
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

#[test]
fn a_key_taken_from_voice_typing_is_said_truly_and_goes_back_to_it() {
    in_own_process("keys_page_voice");
}

#[gpui::test]
fn keys_page_voice(cx: &mut gpui::TestAppContext) {
    if !running_alone("keys_page_voice") { return; }
    let (view, cx) = open_keys_settings(cx);
    let key = crate::voice::DEFAULT_SHORTCUT;
    cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.voice.enabled = true, window, cx)));
    voice_page_settles(cx);
    assert_eq!(bound_to(key, cx).as_deref(), Some("voice.toggle"));
    search_keys("new tab", cx);
    click_voice_control("st-key-global-tab.new-0", cx);
    cx.simulate_keystrokes(key);
    voice_page_settles(cx);
    assert!(voice_page_has("texts", &format!("{key} is already used by Voice typing.")), "{}", voice_page());
    click_voice_control("st-keys-use", cx);
    voice_page_settles(cx);
    assert!(voice_page_has("texts", &format!("Voice typing no longer has {key}.")), "{}", voice_page());
    assert_eq!(bound_to(key, cx).as_deref(), Some("tab.new"));
    let why = cx.update(|_, cx| crate::keys::shortcut_problem(key, cx)).expect_err("the voice setting says it has no key");
    assert!(why.contains("New tab"), "{why}");

    click_voice_control("st-keyoff-global-tab.new-0", cx);
    voice_page_settles(cx);
    assert_eq!(bound_to(key, cx).as_deref(), Some("voice.toggle"));
    assert!(!voice_page_has("texts", &format!("Programs in the terminal now get {key}.")), "voice typing has {key} now: {}", voice_page());
}

#[test]
fn a_change_that_is_not_written_says_so_and_changes_no_key() {
    in_own_process("keys_page_write_fails");
}

#[gpui::test]
fn keys_page_write_fails(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("keys_page_write_fails") { return; }
    let (_view, cx) = open_keys_settings(cx);
    let of = |action: &str| crate::keys::listing().into_iter().find(|(s, _, a)| s == "global" && a == action).unwrap().1;
    let (shipped, palette) = (of("tab.new"), of("app.palette"));
    let field = "st-key-global-tab.new-0";
    search_keys("new tab", cx);
    let held = crate::persist::Held::irreplaceable(&crate::settings::path());
    for keys in ["alt-f8", palette.as_str()] {
        click_voice_control(field, cx);
        cx.simulate_keystrokes(keys);
        voice_page_settles(cx);
        if keys == palette {
            click_voice_control("st-keys-use", cx);
        }
        voice_page_settles(cx);
        let page = voice_page();
        assert!(page["error"].as_str().is_some_and(|e| e.contains("couldn't be saved")), "{page}");
        assert!(!page.to_string().contains("no longer has"), "{page}");
        assert!(saved_keys().is_null());
        assert_eq!((bound_to(&shipped, cx).as_deref(), bound_to(&palette, cx).as_deref(), bound_to("alt-f8", cx)), (Some("tab.new"), Some("app.palette"), None));
    }
    click_voice_control("st-keyoff-global-tab.new-0", cx);
    voice_page_settles(cx);
    assert!(!voice_page().to_string().contains("now get"), "{}", voice_page());
    drop(held);

    // Somebody else gives the same key to another command just before the page writes.
    let mut theirs: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(crate::settings::path()).unwrap()).unwrap();
    theirs["zoom"] = json!(1.1);
    theirs["keys"] = json!({"global": {"alt-f9": "space.new"}});
    crate::mods::set_shared("test.meanwhile".into(), json!(theirs.to_string()));
    click_voice_control(field, cx);
    cx.simulate_keystrokes("alt-f9");
    voice_page_settles(cx);
    voice_page_settles(cx);
    assert_eq!(voice_page()["error"], json!(null));
    assert_eq!(crate::settings::load_person().unwrap().zoom, 1.1, "their change stays");
    assert_eq!((saved_keys()["global"]["alt-f9"].as_str(), bound_to("alt-f9", cx).as_deref()), (Some("tab.new"), Some("tab.new")));
    assert!(voice_page_has("texts", "New space no longer has alt-f9."), "New space lost it without a word: {}", voice_page());
}

#[test]
fn the_keyboard_page_follows_a_keys_json_edited_while_it_is_open() {
    in_own_process("keys_page_hand_edited");
}

#[gpui::test]
fn keys_page_hand_edited(cx: &mut gpui::TestAppContext) {
    if !running_alone("keys_page_hand_edited") { return; }
    let (_view, cx) = open_keys_settings(cx);
    search_keys("t", cx);
    let off = "st-keyoff-terminal-terminal.copy-0";
    let mine = r#"{"global":{"f5":"tab.new"},"terminal":{"f5":"terminal.copy"}}"#;
    let mut wrong = Vec::new();
    std::fs::write(crate::keys::path(), mine).unwrap();
    voice_page_settles(cx);
    assert_eq!(bound_to("f5", cx).as_deref(), Some("tab.new"));
    if !voice_page_has("texts", "f5") {
        wrong.push("the page still lists the old keys");
    }
    // The same key in two sections: off in the terminal, it is the window's there.
    search_keys("t", cx);
    click_voice_control(off, cx);
    voice_page_settles(cx);
    assert_eq!(saved_keys(), serde_json::json!({"terminal": {"f5": "off"}}));
    if voice_page_has("texts", "Programs in the terminal now get f5.") {
        wrong.push("the page says programs get f5, but New tab has it");
    }
    std::fs::write(crate::keys::path(), "{").unwrap();
    voice_page_settles(cx);
    if !voice_page().to_string().contains("keys.json can't be read") || voice_page_has("ids", "st-keyoff-global-tab.new-0") {
        wrong.push("the page does not say that keys.json is broken, and still offers changes");
    }
    std::fs::write(crate::keys::path(), mine).unwrap();
    voice_page_settles(cx);
    if voice_page().to_string().contains("keys.json can't be read") {
        wrong.push("the page stays locked after keys.json was corrected");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn the_apps_reset_clears_shortcuts_saved_right_before_it() {
    in_own_process("keys_page_reset_at_once");
}

#[gpui::test]
fn keys_page_reset_at_once(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("keys_page_reset_at_once") { return; }
    let (view, cx) = open_keys_settings(cx);
    let shipped = crate::keys::listing().into_iter().find(|(s, _, a)| s == "global" && a == "tab.new").unwrap().1;
    // As the page writes it, and the window has not read it yet.
    let mut file: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(crate::settings::path()).unwrap()).unwrap();
    file["keys"] = json!({"global": {shipped.as_str(): "off"}});
    std::fs::write(crate::settings::path(), file.to_string()).unwrap();
    cx.update(|window, cx| view.update(cx, |this, cx| {
        assert!(this.person.keys.is_empty(), "not read yet");
        this.run_as("app.reset", json!({}), true, window, cx);
    }));
    voice_page_settles(cx);
    assert_eq!((saved_keys(), bound_to(&shipped, cx).as_deref()), (json!(null), Some("tab.new")));
}

#[test]
fn with_every_shortcut_off_the_mouse_and_the_reset_key_bring_them_back() {
    in_own_process("keys_page_every_key_off");
}

#[gpui::test]
fn keys_page_every_key_off(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("keys_page_every_key_off") { return; }
    let (view, cx) = open_keys_settings(cx);
    let shipped = crate::keys::listing();
    let new_tab = shipped.iter().find(|(s, _, a)| s == "global" && a == "tab.new").unwrap().1.clone();
    let mut off = crate::settings::KeyChanges::new();
    for (section, keys, _) in shipped.iter().filter(|(.., a)| a != "app.reset") {
        off.entry(section.clone()).or_default().insert(keys.clone(), json!("off"));
    }
    let all_off = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.keys = off.clone(), window, cx)));
        voice_page_settles(cx);
        for (_, keys, _) in shipped.iter().filter(|(s, _, a)| s == "global" && a != "app.reset") {
            assert_eq!(bound_to(keys, cx), None, "{keys}");
        }
    };
    all_off(cx);
    click_voice_control("st-keys-reset-all", cx);
    click_voice_control("st-keys-reset-yes", cx);
    voice_page_settles(cx);
    assert_eq!((saved_keys(), bound_to(&new_tab, cx).as_deref()), (json!(null), Some("tab.new")));
    all_off(cx);
    cx.simulate_keystrokes(crate::keys::ESCAPE_HATCH);
    voice_page_settles(cx);
    assert_eq!((saved_keys(), bound_to(&new_tab, cx).as_deref()), (json!(null), Some("tab.new")));
}

/// Voice typing and the saved changes as given, then Reset all on the page.
fn reset_all_with(voice: bool, shortcut: &str, keys: serde_json::Value, view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| {
        p.voice.enabled = voice;
        p.voice.shortcut = shortcut.into();
        p.keys = serde_json::from_value(keys).unwrap();
    }, window, cx)));
    voice_page_settles(cx);
    assert_eq!(bound_to(shortcut, cx).as_deref() == Some("voice.toggle"), voice && saved_keys()["global"].get(shortcut).is_none_or(|a| a == "off"));
    click_voice_control("st-keys-reset-all", cx);
    click_voice_control("st-keys-reset-yes", cx);
    voice_page_settles(cx);
    assert_eq!((saved_keys(), &voice_page()["error"]), (serde_json::json!(null), &serde_json::json!(null)));
}

#[test]
fn reset_all_gives_a_command_its_key_back_from_voice_typing_and_says_so() {
    in_own_process("keys_page_reset_all_voice");
}

#[gpui::test]
fn keys_page_reset_all_voice(cx: &mut gpui::TestAppContext) {
    if !running_alone("keys_page_reset_all_voice") { return; }
    let (view, cx) = open_keys_settings(cx);
    let shipped = crate::keys::listing().into_iter().find(|(s, _, a)| s == "global" && a == "tab.new").unwrap().1;
    reset_all_with(true, &shipped, serde_json::json!({"global": {shipped.as_str(): "off"}}), &view, cx);
    assert_eq!(bound_to(&shipped, cx).as_deref(), Some("tab.new"));
    assert!(voice_page_has("texts", "Voice typing lost its key to this reset."), "{}", voice_page());
}

#[test]
fn reset_all_says_nothing_when_voice_typing_loses_no_key() {
    in_own_process("keys_page_reset_all_quiet");
}

#[gpui::test]
fn keys_page_reset_all_quiet(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("keys_page_reset_all_quiet") { return; }
    let (view, cx) = open_keys_settings(cx);
    let shipped = crate::keys::listing().into_iter().find(|(s, _, a)| s == "global" && a == "tab.new").unwrap().1;
    let own = crate::voice::DEFAULT_SHORTCUT;
    for (voice, shortcut, keys, runs) in [
        // Voice keeps its key, or gets it back from the command that took it.
        (true, own, json!({"global": {shipped.as_str(): "off"}}), Some("voice.toggle")),
        (true, own, json!({"global": {shipped.as_str(): "off", own: "tab.new"}}), Some("voice.toggle")),
        // Off: it had no key to lose.
        (false, shipped.as_str(), json!({"global": {shipped.as_str(): "off"}}), Some("tab.new")),
    ] {
        reset_all_with(voice, shortcut, keys.clone(), &view, cx);
        assert_eq!(bound_to(shortcut, cx).as_deref(), runs, "{voice} {keys}");
        assert!(!voice_page().to_string().contains("to this reset"), "{voice} {keys}: {}", voice_page());
    }
}
