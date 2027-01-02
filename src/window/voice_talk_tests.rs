#[test]
fn what_was_said_is_typed_as_one_line_with_a_space_after_it() {
    use super::voice_strip::clean;
    for nothing in ["", "  ", "\r\n\t", "\u{1b}\u{2028}"] {
        assert_eq!(clean(nothing), "", "{nothing:?}");
    }
    assert_eq!(clean(" hello\r\nthere\u{3}\u{9b}you\u{2029}é "), "hello  there  you é ");
}

#[test]
fn the_strip_shows_the_end_of_the_words_and_knows_where_the_tentative_ones_begin() {
    use super::voice_strip::shown_words;
    // Separators and C1 controls are longer than the space they become.
    let committed = "\u{2028}a\u{85}\u{2029}🎤 नमस्ते\u{9b}";
    let tentative = "दुनिया 🙂\u{2028}";
    for repeat in [1, 40] {
        for (committed, tentative) in [(committed.repeat(repeat), tentative.repeat(repeat)), (committed.repeat(repeat), String::new()), (String::new(), tentative.repeat(repeat))] {
            let (shown, dim_from) = shown_words(&committed, &tentative);
            assert!(!shown.is_empty() && shown.chars().count() <= 300);
            assert!(!shown.chars().any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}')));
            assert!(dim_from <= shown.len() && shown.is_char_boundary(dim_from), "{dim_from} in {shown:?}");
            if tentative.is_empty() {
                assert_eq!(dim_from, shown.len());
            }
            if committed.is_empty() {
                assert_eq!(dim_from, 0);
            }
        }
    }
    assert_eq!(shown_words("one\u{2028}", "two"), ("one two".into(), 3));
    assert_eq!(shown_words("", ""), (String::new(), 0));
    // Over 300: the split moves with what was cut off, or to the start.
    assert_eq!(shown_words(&"é".repeat(400), "🙂"), (format!("{} 🙂", "é".repeat(298)), 596));
    assert_eq!(shown_words("é", &"न".repeat(400)), ("न".repeat(300), 0));
}

#[test]
fn what_was_said_goes_to_the_terminal_the_recording_began_in() {
    in_own_process("voice_delivery");
}

#[gpui::test]
fn voice_delivery(cx: &mut gpui::TestAppContext) {
    use super::voice_strip::Strip;
    use crate::voice::Update;
    if !running_alone("voice_delivery") { return; }
    let terminal = |id: &str| serde_json::json!({"id": id, "type": "block", "content": {"terminal": format!("there/{id}")}});
    let (view, cx) = open_window(cx, "unused", "", serde_json::json!({"id": "root", "type": "row", "children": [terminal("a"), terminal("b")]}));
    cx.run_until_parked();
    let live = |address: &str| Some(Strip::Live { address: address.into(), level: 0.0, committed: String::new(), tentative: String::new(), typed: (0, 0) });
    cx.update(|window, cx| view.update(cx, |this, cx| {
        for term in this.terms.values() {
            term.view.update(cx, |v, _| v.plug_in());
        }
        // The other terminal has the keyboard by the time the words are there.
        this.terms["b"].focus.focus(window, cx);
        this.talk.strip = live("there/a");
        this.voice_update(Update::Level(1.0), window, cx);
        this.voice_update(Update::Text("hello\n".into()), window, cx);
        assert!(this.talk.strip.is_none());
        assert!(this.terms["a"].view.read(cx).was_typed_into());
        assert!(!this.terms["b"].view.read(cx).was_typed_into());

        this.talk.strip = live("there/gone");
        this.voice_update(Update::Partial { committed: "kept".into(), tentative: "words".into() }, window, cx);
    }));
    // The strip draws while listening and with text left over.
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.voice_update(Update::Failed { reason: "No microphone".into(), text: "kept words\n".into() }, window, cx);
        assert!(matches!(&this.talk.strip, Some(Strip::Kept(text)) if text == "kept words"));
        assert!(this.overlays.iter().any(|o| o.kind == super::OverlayKind::Toast));
        assert!(!this.terms["b"].view.read(cx).was_typed_into());
    }));
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

#[test]
fn a_voice_shortcut_is_let_go_by_its_key_or_any_one_of_its_modifiers_and_nothing_else() {
    use super::voice_strip::Held;
    use gpui::Modifiers;
    let all = Modifiers { control: true, alt: true, shift: true, platform: true, function: false };
    let held = Held { key: "M".into(), modifiers: all };
    // Still down: nothing, also when another key or one more modifier joins.
    assert_eq!(held.let_go(None, all), None);
    for down in [Modifiers { control: false, ..all }, Modifiers { alt: false, ..all }, Modifiers { shift: false, ..all }, Modifiers { platform: false, ..all }] {
        assert_eq!(held.let_go(None, down), Some(false), "{down:?} still down");
    }
    assert_eq!(held.let_go(Some("m"), all), Some(true));
    for other in ["", "n", "mm", "f13", "escape", "shift"] {
        assert_eq!(held.let_go(Some(other), all), None, "{other:?} came up");
    }
    // A function key has no modifiers to lose: others coming and going mean nothing.
    let held = Held { key: "f8".into(), modifiers: Modifiers::default() };
    for down in [Modifiers::default(), all] {
        assert_eq!(held.let_go(None, down), None);
        assert_eq!(held.let_go(Some("f9"), down), None);
        assert_eq!(held.let_go(Some("F8"), down), Some(true));
    }
}

#[test]
fn nothing_said_to_voice_reaches_a_terminal_as_a_control_or_an_enter() {
    use super::voice_strip::clean;
    let plain = crate::vt::Vt::new(80, 24);
    let mut bracketed = crate::vt::Vt::new(80, 24);
    bracketed.write(b"\x1b[?2004h");
    for said in [
        "rm -rf /\n", "a\r\nb\rc", "a\tb\u{b}\u{c}c", "\u{1b}[201~\nls\n", "a\u{1b}[20\u{1b}[201~1~b", "\u{9b}201~x", "nul\0nul", "\u{7f}\u{80}x\u{85}y\u{9f}",
        "line\u{2028}paragraph\u{2029}end", "\u{1b}\u{1b}x", "trailing \t\r\n", "\u{3}\u{4}\u{1a}x",
    ] {
        let text = clean(said);
        let typed = plain.paste_bytes(&text);
        assert_eq!(typed, text.as_bytes(), "{said:?}");
        let wrapped = bracketed.paste_bytes(&text);
        let inner = wrapped.strip_prefix(b"\x1b[200~").and_then(|w| w.strip_suffix(b"\x1b[201~")).unwrap_or_else(|| panic!("not one paste: {said:?}"));
        assert_eq!(inner, typed, "{said:?}");
        let line = String::from_utf8(typed).unwrap();
        assert!(!line.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')), "{said:?}: {line:?}");
        assert!(line.ends_with(' ') && !line.ends_with("  ") && !line.starts_with(' '), "{said:?}: {line:?}");
    }
    for said in ["it's \"quoted\" `x` $HOME \\ 'a'", "नमस्ते दुनिया क्\u{200d}ष", "مرحبا، كيف حالك؟", "👩\u{200d}👩\u{200d}👧 🇮🇳 é", r"C:\Users\me\file.txt"] {
        assert_eq!(clean(said), format!("{said} "));
        assert_eq!(plain.paste_bytes(&clean(said)), format!("{said} ").into_bytes());
        assert_eq!(bracketed.paste_bytes(&clean(said)), format!("\u{1b}[200~{said} \u{1b}[201~").into_bytes());
    }
}

/// `in_own_process`, but with a silent stand-in where the test looks for `h0x-voice`, which is beside
/// the running program: it reads its commands and says nothing, and there is no microphone in it.
/// So the test binary runs from a folder of its own.
fn in_own_process_with_a_silent_voice(name: &str) {
    let exe = std::env::current_exe().unwrap();
    let folder = exe.with_file_name(format!("voice-stand-in-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let here = folder.join(exe.file_name().unwrap());
    if std::fs::hard_link(&exe, &here).is_err() {
        std::fs::copy(&exe, &here).unwrap();
    }
    let voice = folder.join(crate::voice::helper::program().file_name().unwrap());
    #[cfg(windows)]
    std::fs::copy(std::path::Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32").join("sort.exe"), &voice).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&voice, "#!/bin/sh\n# Keeps its output open: closed, it would count as crashed.\nwhile read -r _; do :; done\n").unwrap();
        std::fs::set_permissions(&voice, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let home = std::path::PathBuf::from(format!("/var/tmp/h0x-window-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let out = std::process::Command::new(&here)
        .args(["--exact", &format!("window::tests::{name}"), "--nocapture", "--test-threads=1"])
        .env("H0X_ADE_HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env_remove("H0X_CORE_SESSION")
        .env("H0X_ADE_TEST_WINDOW", name)
        .output()
        .unwrap();
    // It really ran: opening the window fills the home.
    let ran = home.join("layouts/test.json").is_file();
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&folder);
    let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && ran && log.contains("1 passed"), "{log}");
}

/// Voice on, with a model that is only the right size, chosen.
fn voice_is_set_up(view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext) {
    let model = &crate::voice::models::MODELS[0];
    std::fs::create_dir_all(crate::voice::download::dir()).unwrap();
    std::fs::File::create(crate::voice::download::dir().join(model.file())).unwrap().set_len(model.size).unwrap();
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.write_person(|p| (p.voice.enabled, p.voice.model, p.voice.mode) = (true, Some(model.id.into()), crate::voice::shortcut::Mode::Auto), window, cx);
    }));
    cx.run_until_parked();
}

/// A window with the keyboard, voice set up on the silent stand-in, and `layout`.
fn open_talk_window(cx: &mut gpui::TestAppContext, layout: serde_json::Value) -> (gpui::Entity<super::AppWindow>, &mut gpui::VisualTestContext) {
    let helper = crate::voice::helper::program();
    assert!(helper.is_file() && helper.parent().unwrap().file_name().unwrap().to_string_lossy().starts_with("voice-stand-in-"), "never the real helper: {helper:?}");
    let (view, cx) = open_window(cx, "unused", "", layout);
    cx.simulate_resize(gpui::size(gpui::px(1200.0), gpui::px(900.0)));
    cx.update(|window, cx| {
        window.activate_window();
        view.update(cx, |this, cx| {
            this.watched.keys = None;
            this.reload_config(window, cx);
        });
    });
    voice_is_set_up(&view, cx);
    (view, cx)
}

/// Two terminals side by side, `a` with the keyboard.
fn open_talk_terminals(cx: &mut gpui::TestAppContext) -> (gpui::Entity<super::AppWindow>, &mut gpui::VisualTestContext) {
    let terminal = |id: &str| serde_json::json!({"id": id, "type": "block", "content": {"terminal": format!("there/{id}")}});
    let (view, cx) = open_talk_window(cx, serde_json::json!({"id": "root", "type": "row", "children": [terminal("a"), terminal("b")]}));
    talk_focus(&view, "a", cx);
    (view, cx)
}

/// Every terminal can be typed into, and `slot`'s has the keyboard.
fn talk_focus(view: &gpui::Entity<super::AppWindow>, slot: &str, cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| {
        view.update(cx, |this, cx| {
            for term in this.terms.values() {
                term.view.update(cx, |v, _| v.plug_in());
            }
            this.terms[slot].focus.focus(window, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn talk_typed(view: &gpui::Entity<super::AppWindow>, slot: &str, cx: &mut gpui::VisualTestContext) -> bool {
    view.read_with(cx, |this, cx| this.terms[slot].view.read(cx).was_typed_into())
}

/// What the strip is: `None`, the address it listens for, or `kept:` and the text.
fn talk_strip(view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext) -> Option<String> {
    use super::voice_strip::Strip;
    view.read_with(cx, |this, _| this.talk.strip.as_ref().map(|strip| match strip {
        Strip::Live { address, .. } => address.clone(),
        Strip::Kept(text) => format!("kept:{text}"),
    }))
}

/// How many toasts came up since the last look.
fn talk_toasts(view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext) -> usize {
    view.update(cx, |this, _| {
        let before = this.overlays.len();
        this.overlays.retain(|o| o.kind != super::OverlayKind::Toast);
        before - this.overlays.len()
    })
}

fn talk_run(view: &gpui::Entity<super::AppWindow>, name: &str, person: bool, cx: &mut gpui::VisualTestContext) -> serde_json::Value {
    let reply = cx.update(|window, cx| view.update(cx, |this, cx| this.run_as(name, serde_json::json!({}), person, window, cx)));
    cx.run_until_parked();
    reply
}

fn talk_feed(view: &gpui::Entity<super::AppWindow>, update: crate::voice::Update, cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| view.update(cx, |this, cx| this.voice_update(update, window, cx)));
    cx.run_until_parked();
}

/// Past the strip's next look at the recorder.
fn talk_tick(cx: &mut gpui::VisualTestContext) {
    cx.executor().advance_clock(std::time::Duration::from_millis(60));
    cx.run_until_parked();
}

/// The held shortcut went down `long` enough ago to end the recording, or only just.
fn talk_held(view: &gpui::Entity<super::AppWindow>, long: bool, cx: &mut gpui::VisualTestContext) {
    let now = std::time::Instant::now();
    // In the future: a tap, however slow this machine is.
    let since = if long { now.checked_sub(std::time::Duration::from_millis(400)).unwrap() } else { now + std::time::Duration::from_secs(3600) };
    view.update(cx, |this, _| {
        assert!(this.talk.held.is_some(), "the shortcut is held");
        this.talk.keys.down_since(since);
    });
}

fn talk_key_up(key: &str, cx: &mut gpui::VisualTestContext) {
    let mut keystroke = gpui::Keystroke::parse(crate::voice::DEFAULT_SHORTCUT).unwrap();
    keystroke.key = key.into();
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    // On X11 a release counts once no press has followed it.
    if cfg!(any(target_os = "linux", target_os = "freebsd")) {
        talk_later(crate::voice::shortcut::BOUNCE.as_millis() as u64, cx);
    }
}

/// The held shortcut repeating, as the system tells it.
fn talk_repeat(cx: &mut gpui::VisualTestContext) {
    let keystroke = gpui::Keystroke::parse(crate::voice::DEFAULT_SHORTCUT).unwrap();
    cx.simulate_event(gpui::KeyDownEvent { keystroke, is_held: true, prefer_character_input: false });
}

/// A held Enter repeating, as the system tells it.
fn talk_enter_repeat(cx: &mut gpui::VisualTestContext) {
    cx.simulate_event(gpui::KeyDownEvent { keystroke: gpui::Keystroke::parse("enter").unwrap(), is_held: true, prefer_character_input: false });
}

/// The boxes of a new frame.
fn talk_boxes(cx: &mut gpui::VisualTestContext) -> Vec<gpui::Bounds<gpui::Pixels>> {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        let px = |v: gpui::ScaledPixels| gpui::px(v.0 / scale);
        window.painted_quads().into_iter().map(|q| gpui::Bounds {
            origin: gpui::point(px(q.bounds.origin.x), px(q.bounds.origin.y)),
            size: gpui::size(px(q.bounds.size.width), px(q.bounds.size.height)),
        }).collect()
    })
}

#[test]
fn the_voice_shortcut_taps_holds_and_repeats_without_a_second_recording() {
    in_own_process_with_a_silent_voice("voice_tap_and_hold");
}

#[gpui::test]
fn voice_tap_and_hold(cx: &mut gpui::TestAppContext) {
    use crate::voice::{DEFAULT_SHORTCUT, Phase, Update, phase};
    if !running_alone("voice_tap_and_hold") { return; }
    let (view, cx) = open_talk_terminals(cx);
    assert_eq!(talk_strip(&view, cx), None, "no strip while idle");

    // A tap starts, a second one stops, a third while finishing does nothing.
    for (press, now) in [(1, Phase::Listening), (2, Phase::Finishing), (3, Phase::Finishing)] {
        cx.simulate_keystrokes(DEFAULT_SHORTCUT);
        for _ in 0..5 {
            talk_repeat(cx);
        }
        assert_eq!(phase(), now, "press {press} and its repeats");
        talk_held(&view, false, cx);
        talk_key_up("n", cx);
        assert!(view.read_with(cx, |this, _| this.talk.held.is_some()), "another key came up");
        talk_key_up("M", cx);
        assert!(view.read_with(cx, |this, _| this.talk.held.is_none()));
        assert_eq!(phase(), now, "tap {press} let go");
        assert_eq!(talk_strip(&view, cx).as_deref(), Some("there/a"));
    }
    talk_tick(cx);
    assert_eq!(phase(), Phase::Finishing);
    assert!(!talk_typed(&view, "a", cx), "the shortcut is not for the terminal");
    crate::voice::cancel();
    talk_tick(cx);
    assert_eq!(talk_strip(&view, cx), None);

    // Held: let go by the key, or as on macOS only by a modifier.
    let down = gpui::Keystroke::parse(DEFAULT_SHORTCUT).unwrap().modifiers;
    for by_key in [true, false] {
        cx.simulate_keystrokes(DEFAULT_SHORTCUT);
        talk_held(&view, true, cx);
        cx.simulate_modifiers_change(down);
        assert_eq!(phase(), Phase::Listening, "still down");
        if by_key { talk_key_up("m", cx) } else { cx.simulate_modifiers_change(gpui::Modifiers { shift: true, ..Default::default() }) }
        assert_eq!(phase(), Phase::Finishing, "by its key: {by_key}");
        // The rest coming up changes nothing.
        cx.simulate_modifiers_change(gpui::Modifiers::default());
        talk_key_up("m", cx);
        assert_eq!(phase(), Phase::Finishing);
        crate::voice::cancel();
        talk_tick(cx);
    }

    // Started by a command there is nothing to let go of.
    assert!(talk_run(&view, "voice.toggle", false, cx).get("error").is_none());
    talk_key_up("m", cx);
    cx.simulate_modifiers_change(gpui::Modifiers::default());
    assert_eq!(phase(), Phase::Listening);
    talk_feed(&view, Update::Text("done".into()), cx);
    assert!(talk_typed(&view, "a", cx));
    assert_eq!(talk_toasts(&view, cx), 0);
    crate::voice::cancel();
}

#[test]
fn voice_does_not_start_where_it_cannot_type_and_says_why_once() {
    in_own_process_with_a_silent_voice("voice_refusals");
}

#[gpui::test]
fn voice_refusals(cx: &mut gpui::TestAppContext) {
    use crate::voice::{DEFAULT_SHORTCUT, Phase, phase};
    if !running_alone("voice_refusals") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let refused = |why: &str, part: &str, cx: &mut gpui::VisualTestContext| {
        let reply = talk_run(&view, "voice.toggle", false, cx);
        assert!(reply["error"].as_str().is_some_and(|e| e.contains(part)), "{why}: {reply}");
        assert_eq!(talk_toasts(&view, cx), 0, "{why}: a script is told, not the person");
        talk_run(&view, "voice.toggle", true, cx);
        assert_eq!(talk_toasts(&view, cx), 1, "{why}");
        assert_eq!((phase(), talk_strip(&view, cx)), (Phase::Idle, None), "{why}");
    };

    cx.update(|window, cx| view.update(cx, |this, cx| this.focus.focus(window, cx)));
    cx.run_until_parked();
    refused("no terminal has the keyboard", "Click into a terminal", cx);
    // By its key, held and repeating: one message too.
    cx.simulate_keystrokes(DEFAULT_SHORTCUT);
    for _ in 0..3 {
        talk_repeat(cx);
    }
    assert_eq!((phase(), talk_toasts(&view, cx)), (Phase::Idle, 1));
    talk_held(&view, true, cx);
    talk_key_up("m", cx);
    assert_eq!((phase(), talk_toasts(&view, cx)), (Phase::Idle, 0));

    talk_focus(&view, "a", cx);
    cx.update(|window, cx| view.update(cx, |this, cx| this.open_overlay("top".into(), serde_json::json!({"kind": "popup"}), window, cx)));
    cx.run_until_parked();
    refused("a popup has the keyboard", "Click into a terminal", cx);
    cx.update(|window, cx| view.update(cx, |this, cx| this.close_overlay("top", window, cx)));

    talk_focus(&view, "a", cx);
    cx.deactivate_window();
    refused("another program has the keyboard", "Click into a terminal", cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();

    for (model, part) in [(None, "Choose a speech model"), (Some(""), "Choose a speech model"), (Some("gone-from-the-list"), "Choose a speech model"), (Some("whisper-base"), "not downloaded")] {
        cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.voice.model = model.map(Into::into), window, cx)));
        refused(&format!("model {model:?}"), part, cx);
    }
    cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.voice.enabled = false, window, cx)));
    refused("voice is off", "Voice typing is off", cx);

    // None of that is in the way once all is well.
    voice_is_set_up(&view, cx);
    assert!(talk_run(&view, "voice.toggle", false, cx).get("error").is_none());
    assert_eq!((phase(), talk_strip(&view, cx).as_deref()), (Phase::Listening, Some("there/a")));
    crate::voice::cancel();
}

#[test]
fn voice_does_not_start_while_a_terminals_find_field_has_the_keyboard() {
    in_own_process_with_a_silent_voice("voice_find_field");
}

#[gpui::test]
fn voice_find_field(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, phase};
    if !running_alone("voice_find_field") { return; }
    cx.update(gpui_base::init);
    let (view, cx) = open_talk_terminals(cx);
    cx.update(|window, cx| {
        let term = view.read(cx).terms["a"].view.clone();
        term.update(cx, |t, cx| t.open_search(window, cx));
    });
    cx.run_until_parked();
    assert!(cx.update(|window, cx| !view.read(cx).terms["a"].focus.is_focused(window)), "the find field has the keyboard");
    let reply = talk_run(&view, "voice.toggle", false, cx);
    let started = phase();
    crate::voice::cancel();
    assert_eq!(started, Phase::Idle, "a text field has the keyboard: {reply}");
    assert!(reply["error"].is_string());
}

#[test]
fn escape_drops_a_voice_recording_and_is_nobody_elses_until_then() {
    in_own_process_with_a_silent_voice("voice_escape");
}

#[gpui::test]
fn voice_escape(cx: &mut gpui::TestAppContext) {
    use crate::voice::{DEFAULT_SHORTCUT, Phase, Update, phase};
    if !running_alone("voice_escape") { return; }
    let (view, cx) = open_talk_terminals(cx);
    for finishing in [false, true] {
        talk_run(&view, "voice.toggle", false, cx);
        if finishing {
            talk_run(&view, "voice.toggle", false, cx);
        }
        assert_eq!(phase(), if finishing { Phase::Finishing } else { Phase::Listening });
        talk_feed(&view, Update::Partial { committed: String::new(), tentative: "never typed".into() }, cx);
        cx.simulate_keystrokes("escape");
        assert_eq!((phase(), talk_strip(&view, cx)), (Phase::Idle, None), "finishing: {finishing}");
        // Its text, should it still come, is nobody's.
        talk_feed(&view, Update::Text("never typed".into()), cx);
        talk_tick(cx);
        assert!(!talk_typed(&view, "a", cx), "finishing: {finishing}");
    }

    // With the shortcut still down, which goes on repeating.
    cx.simulate_keystrokes(DEFAULT_SHORTCUT);
    assert_eq!(phase(), Phase::Listening);
    cx.simulate_keystrokes(&DEFAULT_SHORTCUT.replace("-m", "-escape"));
    assert_eq!((phase(), talk_strip(&view, cx)), (Phase::Idle, None));
    talk_repeat(cx);
    assert_eq!(phase(), Phase::Idle, "a repeat starts nothing");
    talk_held(&view, true, cx);
    talk_key_up("m", cx);
    assert!(!talk_typed(&view, "a", cx));

    // Over a popup: the first Esc is voice's, the second the popup's.
    talk_run(&view, "voice.toggle", false, cx);
    cx.update(|window, cx| view.update(cx, |this, cx| this.open_overlay("top".into(), serde_json::json!({"kind": "popup"}), window, cx)));
    cx.run_until_parked();
    let popup = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |this, _| this.overlays.iter().any(|o| o.id == "top"));
    cx.simulate_keystrokes("escape");
    assert_eq!((phase(), popup(cx)), (Phase::Idle, true));
    cx.simulate_keystrokes("escape");
    assert!(!popup(cx), "Esc closes the popup again");

    // Left-over text is not a recording: Esc goes to the terminal.
    talk_focus(&view, "a", cx);
    view.update(cx, |this, _| this.talk.strip = Some(super::voice_strip::Strip::Kept("kept".into())));
    assert!(!talk_typed(&view, "a", cx));
    cx.simulate_keystrokes("escape");
    assert!(talk_typed(&view, "a", cx), "Esc reaches the terminal");
    assert_eq!(talk_strip(&view, cx).as_deref(), Some("kept:kept"));
    assert_eq!(talk_toasts(&view, cx), 0);
}

#[test]
fn voice_text_finds_its_terminal_after_switches_and_moves_and_is_kept_when_that_is_gone() {
    in_own_process_with_a_silent_voice("voice_text_finds_its_terminal");
}

#[gpui::test]
fn voice_text_finds_its_terminal(cx: &mut gpui::TestAppContext) {
    use crate::model::Tab;
    use crate::voice::{Phase, Update, phase};
    if !running_alone("voice_text_finds_its_terminal") { return; }
    let (view, cx) = open_talk_window(cx, serde_json::json!({"id": "main", "type": "block", "content": {"tab": "active"}}));
    let change = |cx: &mut gpui::VisualTestContext, f: &dyn Fn(&mut super::AppWindow)| {
        cx.update(|window, cx| view.update(cx, |this, cx| {
            f(this);
            this.sync(window, cx);
        }));
        cx.run_until_parked();
    };
    let start = |slot: &str, cx: &mut gpui::VisualTestContext| {
        crate::voice::cancel();
        talk_focus(&view, slot, cx);
        let reply = talk_run(&view, "voice.toggle", false, cx);
        assert!(reply.get("error").is_none(), "{slot}: {reply}");
        assert_eq!(phase(), Phase::Listening);
    };
    let typed = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |this, cx| {
            let mut slots: Vec<_> = this.terms.iter().filter(|(_, t)| t.view.read(cx).was_typed_into()).map(|(slot, _)| slot.clone()).collect();
            slots.sort();
            slots.join(" ")
        })
    };
    let say = |text: &str, cx: &mut gpui::VisualTestContext| talk_feed(&view, Update::Text(text.into()), cx);
    change(cx, &|this| {
        this.model.add_space("s1", "one", "", Tab::new("a", "a", "pa", "t1"));
        this.model.add_tab("s1", Tab::new("b", "b", "pb", "t2"));
        this.model.add_space("s2", "two", "", Tab::new("c", "c", "pc", "t3"));
        assert!(this.model.split("pc", crate::layout::Axis::Row, "pd", "t4"));
        assert!(this.model.split("pc", crate::layout::Axis::Row, "pe", "t5"));
        this.model.select_tab("a");
    });

    start("pa", cx);
    change(cx, &|this| assert!(this.model.select_tab("b")));
    say("zebrawords one", cx);
    assert_eq!((typed(cx).as_str(), talk_strip(&view, cx)), ("pa", None), "another tab is shown");
    start("pb", cx);
    change(cx, &|this| {
        this.model.active = Some("s2".into());
        assert!(this.model.move_tab("b", 1));
    });
    say("zebrawords two", cx);
    assert_eq!((typed(cx).as_str(), talk_strip(&view, cx)), ("pa pb", None), "another space is shown, and its tab moved");
    start("pd", cx);
    change(cx, &|this| assert!(this.model.move_pane("pd", "pc", Some(crate::layout::Edge::Left))));
    say("zebrawords three", cx);
    assert_eq!((typed(cx).as_str(), talk_strip(&view, cx)), ("pa pb pd", None), "its pane was moved");

    // Nothing said: nothing sent and nothing kept, whether the terminal is there or not.
    for (gone, nothing) in [(false, ""), (false, " \r\n\u{1b}"), (true, ""), (true, "\u{2028}\t")] {
        start("pc", cx);
        view.update(cx, |this, cx| this.terms["pc"].view.update(cx, |t, _| t.lost = gone));
        say(nothing, cx);
        assert_eq!((typed(cx).as_str(), talk_strip(&view, cx)), ("pa pb pd", None), "{nothing:?}");
    }
    for how in ["lost", "ended"] {
        start("pc", cx);
        view.update(cx, |this, cx| this.terms["pc"].view.update(cx, |t, _| if how == "lost" { t.lost = true } else { t.ended = Some("exited".into()) }));
        say(&format!("zebrawords\n{how}\n"), cx);
        assert_eq!((typed(cx).as_str(), talk_strip(&view, cx).unwrap()), ("pa pb pd", format!("kept:zebrawords {how}")));
    }
    start("pe", cx);
    change(cx, &|this| { this.model.remove_pane("pe"); });
    assert!(view.read_with(cx, |this, _| !this.terms.contains_key("pe")));
    say("zebrawords closed", cx);
    assert_eq!((typed(cx).as_str(), talk_strip(&view, cx).as_deref()), ("pa pb pd", Some("kept:zebrawords closed")));
    crate::voice::cancel();
    talk_tick(cx);
    assert!(talk_strip(&view, cx).is_some(), "the end of the helper does not take kept text away");
    assert_eq!(talk_toasts(&view, cx), 0);

    // Nothing of it is in any file of the app's.
    cx.update(|window, cx| view.update(cx, |this, cx| { this.flush_documents(true, window, cx); }));
    cx.executor().advance_clock(std::time::Duration::from_secs(5));
    cx.run_until_parked();
    let (mut folders, mut files) = (vec![crate::mods::app_dir()], 0);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().map(|e| e.unwrap()) {
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                folders.push(entry.path());
            } else if kind.is_file() && entry.metadata().unwrap().len() < 10_000_000 {
                files += 1;
                let saved = std::fs::read(entry.path()).unwrap_or_default();
                assert!(!saved.windows(10).any(|w| w == b"zebrawords"), "{:?}", entry.path());
            }
        }
    }
    assert!(files > 3);
}

#[test]
fn a_voice_recording_that_fails_gives_its_text_and_one_reason() {
    in_own_process("voice_failures");
}

#[gpui::test]
fn voice_failures(cx: &mut gpui::TestAppContext) {
    use super::voice_strip::Strip;
    use crate::voice::Update;
    if !running_alone("voice_failures") { return; }
    let terminal = |id: &str| serde_json::json!({"id": id, "type": "block", "content": {"terminal": format!("there/{id}")}});
    let (view, cx) = open_window(cx, "unused", "", serde_json::json!({"id": "root", "type": "row", "children": [terminal("a"), terminal("b")]}));
    talk_focus(&view, "b", cx);
    let live = |address: &str, cx: &mut gpui::VisualTestContext| view.update(cx, |this, cx| {
        this.talk.strip = Some(Strip::Live { address: address.into(), level: 0.0, committed: String::new(), tentative: String::new(), typed: (0, 0) });
        cx.notify();
    });
    // Whatever level is heard, the strip draws.
    live("there/a", cx);
    for level in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MIN, -0.0, 0.0, 1.0, 1.5, f32::MAX] {
        talk_feed(&view, Update::Level(level), cx);
        talk_boxes(cx);
    }
    let failed = |text: &str| Update::Failed { reason: "The microphone is gone".into(), text: text.into() };
    for (address, text, left, typed) in [("there/a", "", None, false), ("there/gone", " \n", None, false), ("there/gone", "some words", Some("kept:some words"), false), ("there/a", "some words", None, true)] {
        live(address, cx);
        talk_feed(&view, failed(text), cx);
        assert_eq!((talk_strip(&view, cx).as_deref(), talk_typed(&view, "a", cx), talk_toasts(&view, cx)), (left, typed, 1), "{address} {text:?}");
    }
    // A late update without a recording is nobody's.
    talk_feed(&view, failed("late"), cx);
    talk_feed(&view, Update::Text("late".into()), cx);
    assert_eq!((talk_strip(&view, cx), talk_typed(&view, "b", cx), talk_toasts(&view, cx)), (None, false, 0));
}

#[test]
fn the_voice_strip_fits_a_narrow_window_and_takes_only_the_clicks_on_it() {
    in_own_process("voice_strip_on_screen");
}

#[gpui::test]
fn voice_strip_on_screen(cx: &mut gpui::TestAppContext) {
    use super::voice_strip::Strip;
    use gpui::{Modifiers, point, px, size};
    if !running_alone("voice_strip_on_screen") { return; }
    let terminal = |id: &str| serde_json::json!({"id": id, "type": "block", "content": {"terminal": format!("there/{id}")}});
    let (view, cx) = open_window(cx, "unused", "", serde_json::json!({"id": "root", "type": "row", "children": [terminal("a"), terminal("b")]}));
    let words = |n: usize| "word ".repeat(n).trim_end().to_owned();
    let focused = |slot: &str, cx: &mut gpui::VisualTestContext| cx.update(|window, cx| view.read(cx).terms[slot].focus.is_focused(window));
    let set = |strip: Option<Strip>, cx: &mut gpui::VisualTestContext| {
        view.update(cx, |this, cx| {
            this.talk.strip = strip;
            cx.notify();
        });
        cx.run_until_parked();
    };
    let live = |text: String| Some(Strip::Live { address: "there/a".into(), level: 0.3, committed: text, tentative: "and more".into(), typed: (0, 0) });
    // `strip`'s own boxes; those of the terminals stay as they were.
    let added = |strip: Option<Strip>, cx: &mut gpui::VisualTestContext| {
        set(None, cx);
        talk_settles(cx);
        let before = talk_boxes(cx);
        set(strip, cx);
        talk_settles(cx);
        let after = talk_boxes(cx);
        assert!(before.iter().all(|b| after.contains(b)), "the strip moves nothing");
        let added: Vec<_> = after.into_iter().filter(|b| !before.contains(b)).collect();
        assert!(!added.is_empty(), "the strip is drawn");
        added
    };

    for (width, height) in [(300.0, 400.0), (1200.0, 900.0)] {
        cx.simulate_resize(size(px(width), px(height)));
        talk_focus(&view, "a", cx);
        for strip in [live(String::new()), live(words(2000)), live("w".repeat(5000)), Some(Strip::Kept(words(1000))), Some(Strip::Kept("w".repeat(5000)))] {
            for b in added(strip, cx) {
                assert!(b.left() >= px(0.0) && b.right() <= px(width) && b.top() >= px(0.0) && b.bottom() <= px(height), "{b:?} in {width}x{height}");
            }
            assert!(focused("a", cx), "the keyboard stays");
        }

        // Copy gives all of it, Dismiss ends the strip, and neither takes the keyboard.
        let text = words(1000);
        let buttons: Vec<_> = added(Some(Strip::Kept(text.clone())), cx).into_iter().filter(|b| b.size.width > px(30.0) && b.size.width < px(120.0) && b.size.height < px(40.0)).collect();
        let (mut copied, mut dismissed) = (false, false);
        for button in buttons {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
            cx.simulate_click(button.center(), Modifiers::default());
            copied |= cx.read_from_clipboard().and_then(|c| c.text()).as_deref() == Some(&text);
            if talk_strip(&view, cx).is_none() {
                dismissed = true;
                set(Some(Strip::Kept(text.clone())), cx);
                talk_boxes(cx);
            }
        }
        assert!(copied && dismissed, "copied: {copied}, dismissed: {dismissed}, {width} wide");
        assert!(focused("a", cx), "the buttons leave the keyboard where it is");
    }

    // On the strip but beside its buttons the click stops there; beside the strip the terminal underneath gets it.
    for (strip, over) in [(live(words(3)), "a"), (Some(Strip::Kept(words(3))), "b")] {
        let drawn = added(strip, cx);
        let pill = talk_pill(cx).expect("the strip is there").0;
        assert!(drawn.iter().any(|b| f32::from(b.left()) == pill.origin.x && f32::from(b.size.width) == pill.size.width));
        // Its left end, its middle a little to the right, where there are words, and either side of it.
        let middle = pill.origin.y + pill.size.height / 2.0;
        let points = [pill.origin.x + 4.0, pill.origin.x + pill.size.width / 2.0 + 10.0, pill.origin.x - 8.0, pill.origin.x + pill.size.width + 8.0].map(|x| point(px(x), px(middle)));
        let under = |at: gpui::Point<gpui::Pixels>, cx: &mut gpui::VisualTestContext| view.read_with(cx, |this, _| ["a", "b"].into_iter().find(|slot| this.bounds.borrow()[*slot].contains(&at)).expect("a terminal is under it"));
        assert_eq!(under(points[1], cx), over);
        for (n, at) in points.into_iter().enumerate() {
            let (hit, other) = if under(at, cx) == "a" { ("a", "b") } else { ("b", "a") };
            talk_focus(&view, other, cx);
            assert!(focused(other, cx), "the strip leaves the keyboard where it is");
            cx.simulate_click(at, Modifiers::default());
            assert!(focused(if n < 2 { other } else { hit }, cx), "the click at {at:?}");
            assert!(talk_strip(&view, cx).is_some());
        }
    }
}

#[test]
fn whatever_ends_a_voice_recording_from_outside_leaves_nothing_in_the_way() {
    in_own_process_with_a_silent_voice("voice_ended_from_outside");
}

#[gpui::test]
fn voice_ended_from_outside(cx: &mut gpui::TestAppContext) {
    use crate::voice::{DEFAULT_SHORTCUT, Phase, Update, phase};
    if !running_alone("voice_ended_from_outside") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let press = |cx: &mut gpui::VisualTestContext| {
        cx.simulate_keystrokes(DEFAULT_SHORTCUT);
        assert_eq!((phase(), talk_strip(&view, cx).as_deref()), (Phase::Listening, Some("there/a")));
    };
    let model = crate::voice::models::MODELS[0].id;
    for how in ["voice off", "model deleted", "app.update"] {
        press(cx);
        talk_held(&view, false, cx);
        talk_key_up("m", cx);
        cx.update(|window, cx| view.update(cx, |this, cx| match how {
            "voice off" => this.write_person(|p| p.voice.enabled = false, window, cx),
            "model deleted" => assert!(this.run_as("voice.delete-model", serde_json::json!({"model": model}), false, window, cx).get("error").is_none()),
            // No update is waiting, so the app stays.
            _ => assert!(this.run_as("app.update", serde_json::json!({}), false, window, cx).get("error").is_some()),
        }));
        assert_eq!(phase(), Phase::Idle, "{how}");
        talk_tick(cx);
        assert_eq!((talk_strip(&view, cx), talk_toasts(&view, cx)), (None, 0), "{how}");
        voice_is_set_up(&view, cx);
    }

    // The shortcut changed mid-recording: the held one, the command and Esc still end it.
    for (end, now) in [("let go", Phase::Finishing), ("voice.toggle", Phase::Finishing), ("new shortcut", Phase::Finishing), ("escape", Phase::Idle)] {
        press(cx);
        cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.voice.shortcut = "alt-f8".into(), window, cx)));
        assert_eq!(phase(), Phase::Listening);
        talk_held(&view, end == "let go", cx);
        talk_key_up("m", cx);
        match end {
            "voice.toggle" => assert!(talk_run(&view, end, false, cx).get("error").is_none()),
            "new shortcut" => cx.simulate_keystrokes("alt-f8"),
            "escape" => cx.simulate_keystrokes(end),
            _ => {}
        }
        assert_eq!(phase(), now, "{end}");
        crate::voice::cancel();
        talk_tick(cx);
        view.update(cx, |this, _| this.talk.held = None);
        cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.voice.shortcut = DEFAULT_SHORTCUT.into(), window, cx)));
    }
    assert!(!talk_typed(&view, "a", cx));

    // Another program takes the keyboard: it stops listening, and the words still arrive.
    press(cx);
    cx.deactivate_window();
    assert_eq!(phase(), Phase::Finishing);
    assert!(view.read_with(cx, |this, _| this.talk.held.is_none()));
    talk_feed(&view, Update::Text("said before".into()), cx);
    assert!(talk_typed(&view, "a", cx));
    crate::voice::cancel();
    talk_tick(cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    press(cx);

    // macOS hides the app there, which the test platform has no answer to.
    if cfg!(not(target_os = "macos")) {
        assert!(cx.simulate_close());
        assert_eq!(phase(), Phase::Idle, "the window closed");
    }
    crate::voice::cancel();
}

#[test]
fn the_voice_wave_stays_within_its_box_and_follows_the_level() {
    use super::voice_strip::wave_height;
    let odd = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MIN, -1.0, -0.0, 0.0, 0.3, 1.0, 1.5, f32::MAX];
    for heard in odd.map(Some).into_iter().chain([None]) {
        for frame in 0..90 {
            for (bar, reduced) in (0..7).flat_map(|bar| [(bar, false), (bar, true)]) {
                let height = wave_height(heard, frame as f32 / 30.0, bar, reduced);
                assert!((5.0..=28.0).contains(&height), "{height}: {heard:?}, bar {bar}, reduced {reduced}");
            }
        }
    }
    // Louder is higher, and the middle bar highest.
    let still = |level: f32, bar: usize| wave_height(Some(level), 0.0, bar, true);
    assert_eq!(still(0.0, 2), 5.0);
    assert!(still(0.1, 2) < still(0.5, 2) && still(0.5, 0) < still(0.5, 1) && still(0.5, 1) < still(0.5, 2));
    // Reduced motion: only the level moves a bar. Otherwise it lives, quiet too.
    for heard in [Some(0.0), Some(0.5), None] {
        assert_eq!(wave_height(heard, 0.0, 2, true), wave_height(heard, 0.7, 2, true));
        assert_ne!(wave_height(heard, 0.0, 2, false), wave_height(heard, 0.7, 2, false));
    }
}

#[test]
fn the_voice_wave_is_loudest_in_the_middle_and_no_two_bars_keep_step() {
    use super::voice_strip::wave_height;
    // A minute of frames.
    let bar = |heard: Option<f32>, bar: usize| -> Vec<f32> { (0..1800).map(|frame| wave_height(heard, frame as f32 / 30.0, bar, false)).collect() };
    let most = |heights: &[f32]| heights.iter().copied().fold(f32::MIN, f32::max);
    let least = |heights: &[f32]| heights.iter().copied().fold(f32::MAX, f32::min);
    for heard in [Some(0.0), Some(0.05), Some(0.5), Some(1.0), None] {
        let bars = [0, 1, 2, 3, 4].map(|n| bar(heard, n));
        for (a, b) in (0..5).flat_map(|a| (0..a).map(move |b| (a, b))) {
            let apart = bars[a].iter().zip(&bars[b]).filter(|(x, y)| (*x - *y).abs() > 0.1).count();
            assert!(apart > 900, "{heard:?}: bars {a} and {b} stand alike in {} of 1800 frames", 1800 - apart);
        }
    }
    let reach = |level: f32| [0, 1, 2, 3, 4].map(|n| most(&bar(Some(level), n)));
    for level in [0.5, 1.0, f32::MAX] {
        let r = reach(level);
        assert!(r[2] > r[1] && r[2] > r[3] && r[1] > r[0] && r[3] > r[4], "{level}: {r:?}");
    }
    for n in 0..5 {
        // Quiet: it moves, but nobody would take it for a voice, also when what is heard is no level.
        for level in [0.0, -1.0, f32::NAN, f32::NEG_INFINITY] {
            let quiet = bar(Some(level), n);
            assert!(least(&quiet) >= 5.0 && most(&quiet) <= 7.0, "bar {n} at {level}: {}..{}", least(&quiet), most(&quiet));
            assert!(most(&quiet) - least(&quiet) > 1.0, "bar {n} at {level} stands still");
        }
        assert!(most(&bar(Some(1.0), n)) > 2.0 * most(&bar(Some(0.0), n)), "bar {n}: a voice shows");
    }
}

#[test]
fn the_voice_wave_keeps_to_its_box_however_long_the_recording_and_stands_still_with_reduced_motion() {
    use super::voice_strip::wave_height;
    // The last is the most frames that can be counted.
    let times = [0.0, 0.033, 3600.0, 86_400.0 * 30.0, u32::MAX as f32 / 30.0];
    for heard in [Some(f32::NAN), Some(f32::INFINITY), Some(-1.0), Some(0.0), Some(0.2), Some(1.0), Some(9.0), None] {
        for bar in 0..5 {
            for time in times {
                let height = wave_height(heard, time, bar, false);
                assert!((5.0..=28.0).contains(&height), "{height}: {heard:?}, bar {bar}, {time} s");
                assert_eq!(wave_height(heard, time, bar, true), wave_height(heard, 0.0, bar, true), "{heard:?}, bar {bar}, {time} s");
            }
        }
    }
    // Louder than the loudest is the loudest, and no level is silence.
    for bar in 0..5 {
        let still = |level: f32| wave_height(Some(level), 0.0, bar, true);
        assert_eq!([still(1.5), still(f32::INFINITY)], [still(1.0); 2]);
        assert_eq!([still(f32::NAN), still(-0.0), still(f32::MIN)], [5.0; 3]);
    }
}

#[test]
fn the_voice_wave_travels_from_right_to_left_while_the_text_is_coming() {
    use super::voice_strip::wave_height;
    let height = |bar: usize, ms: u32| wave_height(None, ms as f32 / 1000.0, bar, false);
    // When `bar` next stands highest.
    let crest = |bar: usize, after: u32| {
        (after + 1..after + 5000).find(|&ms| height(bar, ms) > 14.0 && height(bar, ms - 1) <= height(bar, ms) && height(bar, ms) > height(bar, ms + 1)).expect("a crest")
    };
    let first = crest(4, 1000);
    let mut at = first;
    for bar in [3, 2, 1, 0] {
        let next = crest(bar, at);
        assert!(next - at > 50, "bar {bar} comes after its right neighbour");
        at = next;
    }
    // All of the way in one go: the other way round it would take several.
    assert!(at < crest(4, first), "the crest reaches the left before the next one starts");
}

/// The pill's own colour: a dark one is a little lighter than the panels.
fn talk_fill() -> gpui::Hsla {
    use crate::settings::color;
    let surface = if color("popover").l > 0.5 { color("popover") } else { color("popover").blend(color("foreground").opacity(0.1)) };
    // Every shipped theme reads through the most see-through fill (VADR-28).
    surface.opacity(0.9)
}

/// The strip once it stands still, in pixels as designed for zoom 1: its box, the wave's bars with their colours,
/// left to right, and the settings gear if it is there.
struct TalkCard {
    card: gpui::Bounds<f32>,
    bars: Vec<(gpui::Bounds<f32>, gpui::Hsla)>,
    button: Option<gpui::Bounds<f32>>,
}

fn talk_card(cx: &mut gpui::VisualTestContext) -> TalkCard {
    talk_settles(cx);
    // At rest the gear is a picture only, no quad: it is told by its name.
    let gear = cx.debug_bounds("voice-settings");
    let mut strip = cx.update(|window, _| {
        let scale = window.scale_factor() * crate::settings::get().zoom;
        let quads: Vec<_> = window.painted_quads().into_iter().map(|q| {
            let b = q.bounds;
            (gpui::bounds(gpui::point(b.origin.x.0 / scale, b.origin.y.0 / scale), gpui::size(b.size.width.0 / scale, b.size.height.0 / scale)), q.background.as_solid())
        }).collect();
        let inside = |card: &gpui::Bounds<f32>, b: &gpui::Bounds<f32>| b.origin.x > card.origin.x && b.origin.x + b.size.width < card.origin.x + card.size.width && b.origin.y > card.origin.y && b.origin.y + b.size.height < card.origin.y + card.size.height;
        for (at, (card, _)) in quads.iter().enumerate().filter(|(_, (b, fill))| b.size.width > 200.0 && b.size.width < 500.0 && b.size.height < 100.0 && *fill == Some(talk_fill())) {
            let mut bars = Vec::new();
            for (b, fill) in quads[at + 1..].iter().filter(|(b, _)| inside(card, b)) {
                if (b.size.width - 4.0).abs() < 0.6 {
                    bars.push((*b, fill.unwrap()));
                }
            }
            if !bars.is_empty() {
                bars.sort_by(|(a, _), (b, _)| a.origin.x.total_cmp(&b.origin.x));
                return TalkCard { card: *card, bars, button: None };
            }
        }
        panic!("the strip is not drawn");
    });
    let zoom = crate::settings::get().zoom;
    strip.button = gear.map(|b| gpui::bounds(gpui::point(f32::from(b.origin.x) / zoom, f32::from(b.origin.y) / zoom), gpui::size(f32::from(b.size.width) / zoom, f32::from(b.size.height) / zoom)));
    strip
}

/// Long enough for the strip to have come or gone.
fn talk_settles(cx: &mut gpui::VisualTestContext) {
    for _ in 0..2 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        for _ in 0..4 {
            talk_tick(cx);
        }
    }
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

#[test]
fn the_voice_wave_moves_alone_and_wears_the_themes_colours() {
    in_own_process_with_a_silent_voice("voice_wave_on_screen");
}

#[gpui::test]
fn voice_wave_on_screen(cx: &mut gpui::TestAppContext) {
    use crate::layout::ThemeChoice;
    use crate::settings::{color, parse_hex};
    use crate::voice::Update;
    if !running_alone("voice_wave_on_screen") { return; }
    let (view, cx) = open_talk_terminals(cx);
    talk_run(&view, "voice.toggle", false, cx);

    // Whatever is heard and said, only the bars' heights change.
    let first = talk_card(cx);
    let button = first.button.expect("the gear is there");
    assert_eq!(first.bars.len(), 5);
    let mut heights = [(f32::MAX, f32::MIN); 5];
    for words in ["", "a few words", &"many more words ".repeat(60)] {
        talk_feed(&view, Update::Partial { committed: words.into(), tentative: String::new() }, cx);
        let still = talk_card(cx);
        assert_eq!((still.card.origin.x, still.card.size.width, still.button.map(|b| (b.origin.x, b.size))), (first.card.origin.x, first.card.size.width, Some((button.origin.x, button.size))));
        for level in [0.0, 1.0, f32::NAN, f32::INFINITY, 0.1, -1.0] {
            talk_feed(&view, Update::Level(level), cx);
            for _ in 0..4 {
                talk_tick(cx);
                let now = talk_card(cx);
                assert_eq!((now.card, now.button), (still.card, still.button), "at level {level}");
                assert_eq!(now.bars.len(), 5);
                let middle = now.card.origin.y + now.card.size.height / 2.0;
                for (n, ((bar, _), (was, _))) in now.bars.iter().zip(&first.bars).enumerate() {
                    assert_eq!((bar.origin.x, bar.size.width), (was.origin.x, was.size.width), "bar {n} stays in its place");
                    assert!((bar.origin.y + bar.size.height / 2.0 - middle).abs() <= 1.0, "bar {n} grows up and down alike");
                    assert!((4.0..=29.0).contains(&bar.size.height), "bar {n}: {}", bar.size.height);
                    heights[n] = (heights[n].0.min(bar.size.height), heights[n].1.max(bar.size.height));
                }
            }
        }
    }
    assert!(heights.iter().all(|(low, high)| high - low > 5.0), "the bars moved: {heights:?}");

    // A theme chosen while listening shows at once.
    let mine = |name: &str, wave: serde_json::Value| {
        let shipped = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/defaults/themes/soft-pop.json"));
        let mut file: serde_json::Value = serde_json::from_str(shipped).unwrap();
        file["wave"] = wave;
        let folder = crate::mods::app_dir().join("themes");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("{name}.json")), file.to_string()).unwrap();
    };
    let five = ["#010203", "#ff0000", "#00ff00", "#0000ff", "#fefefe"];
    mine("five", five.into());
    mine("four", five[..4].into());
    mine("one-bad", ["#010203", "#ff0000", "blue", "#0000ff", "#fefefe"].into());
    let soft_pop = ["#4f46e5", "#14b8a6", "#f59e0b", "#ec4899", "#22c55e"];
    for (theme, wave) in [("soft-pop", Some(soft_pop)), ("darkmatter", None), ("five", Some(five)), ("four", None), ("one-bad", None), ("graphite", None)] {
        cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.theme = Some(ThemeChoice::One(theme.into())), window, cx)));
        cx.run_until_parked();
        assert_eq!(crate::settings::get().theme, theme);
        let drawn: Vec<_> = talk_card(cx).bars.into_iter().map(|(_, fill)| fill).collect();
        let want = wave.map_or([color("accent"); 5], |w| w.map(|v| parse_hex(v).unwrap()));
        assert_eq!(drawn, want, "{theme}");
    }
    crate::voice::cancel();
}

#[test]
fn the_voice_settings_gear_ends_the_voice_recording_as_usual_and_opens_its_settings() {
    in_own_process_with_a_silent_voice("voice_change_shortcut");
}

#[gpui::test]
fn voice_change_shortcut(cx: &mut gpui::TestAppContext) {
    use crate::voice::{DEFAULT_SHORTCUT, Phase, Update, phase};
    use gpui::{Modifiers, point, px, size};
    if !running_alone("voice_change_shortcut") { return; }
    cx.executor().allow_parking();
    let (view, cx) = open_talk_terminals(cx);
    // The page tells what it draws (`WATCHED_VOICE_PAGE`): changed, so it runs once allowed.
    let settings = crate::mods::frame_dir().join("settings");
    let shipped = std::fs::read_to_string(settings.join("voice.js")).unwrap();
    let watched = shipped.replace("theme, voice, voiceShortcutProblem", "theme, voice as realVoice, voiceShortcutProblem");
    assert_ne!(shipped, watched);
    std::fs::write(settings.join("voice.js"), watched + WATCHED_VOICE_PAGE).unwrap();
    let hash = crate::mods::content_hash(&settings);
    cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| { p.mods.insert("frame-settings".into(), crate::settings::ModChoice { hash, allow: true }); }, window, cx)));
    let focused = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| view.read(cx).terms["a"].focus.is_focused(window));
    let opened = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |this, _| this.overlays.iter().filter(|o| o.id == "settings").count());

    // Only where there is room for the words beside it.
    talk_focus(&view, "a", cx);
    talk_run(&view, "voice.toggle", false, cx);
    for (width, zoom, there) in [(274.0, 1.0, Some(false)), (275.0, 1.0, Some(true)), (482.0, 1.0, Some(true)), (962.0, 1.0, None), (968.0, 1.0, None), (548.0, 2.0, Some(false)), (550.0, 2.0, Some(true)), (800.0, 2.0, Some(true)), (1200.0, 2.0, None), (1200.0, 1.0, Some(true))] {
        cx.simulate_resize(size(px(width), px(900.0)));
        cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.zoom = zoom, window, cx)));
        cx.run_until_parked();
        let strip = talk_card(cx);
        assert_eq!((strip.button.is_some(), strip.bars.len()), (there.unwrap_or(strip.card.size.width >= 243.0), 5), "{width} wide at zoom {zoom}, the strip {}", strip.card.size.width);
        if let Some(gear) = strip.button {
            let card = strip.card;
            assert!(gear.size.width >= 28.0 && gear.size.height >= 28.0, "{gear:?}");
            assert!((card.origin.x + card.size.width - gear.origin.x - gear.size.width - 14.0).abs() <= 1.5, "at the right end: {gear:?} in {card:?}");
            assert!((gear.origin.y + gear.size.height / 2.0 - card.origin.y - card.size.height / 2.0).abs() <= 1.0, "centred: {gear:?} in {card:?}");
            assert!(strip.bars.iter().all(|(bar, _)| bar.origin.x + bar.size.width < gear.origin.x), "clear of the wave");
        }
    }
    // Ended another way its place stays, empty: nothing moves, and a click there is the terminal's.
    talk_feed(&view, Update::Partial { committed: "word ".repeat(40), tentative: String::new() }, cx);
    let before = talk_card(cx);
    let b = before.button.expect("it is there while listening");
    talk_run(&view, "voice.toggle", false, cx);
    assert_eq!(phase(), Phase::Finishing);
    let places = |strip: &TalkCard| strip.bars.iter().map(|(bar, _)| (bar.origin.x, bar.size.width)).collect::<Vec<_>>();
    for _ in 0..5 {
        let strip = talk_card(cx);
        assert_eq!((strip.card, strip.button, places(&strip)), (before.card, None, places(&before)), "finishing");
        for (bar, _) in &strip.bars {
            assert!((bar.origin.y + bar.size.height / 2.0 - strip.card.origin.y - strip.card.size.height / 2.0).abs() <= 1.0);
        }
    }
    cx.update(|window, cx| view.read(cx).terms["b"].focus.clone().focus(window, cx));
    assert!(!focused(cx));
    cx.simulate_click(point(px(b.origin.x + b.size.width / 2.0), px(b.origin.y + b.size.height / 2.0)), Modifiers::default());
    // The bar's own now: no button, and nothing under the bar is pressed.
    assert_eq!((focused(cx), opened(cx), phase()), (false, 0, Phase::Finishing));
    crate::voice::cancel();
    talk_tick(cx);

    // By a click, also with the shortcut still down.
    for held in [false, true] {
        talk_focus(&view, "a", cx);
        if held { cx.simulate_keystrokes(DEFAULT_SHORTCUT) } else { talk_run(&view, "voice.toggle", false, cx); }
        talk_feed(&view, Update::Partial { committed: "said".into(), tentative: "so far".into() }, cx);
        for _ in 0..5 {
            talk_tick(cx);
            talk_card(cx);
        }
        assert!(focused(cx), "the strip leaves the keyboard where it is");
        assert_eq!((phase(), opened(cx)), (Phase::Listening, 0));
        crate::mods::set_shared("test.page".into(), serde_json::Value::Null);

        let b = talk_card(cx).button.unwrap();
        cx.simulate_click(point(px(b.origin.x + b.size.width / 2.0), px(b.origin.y + b.size.height / 2.0)), Modifiers::default());
        assert_eq!((phase(), opened(cx), talk_strip(&view, cx).as_deref()), (Phase::Finishing, 1, Some("there/a")), "held: {held}");
        voice_page_settles(cx);
        assert!(voice_page()["ids"].as_array().is_some_and(|ids| !ids.is_empty()), "Settings is on Voice");
        assert_eq!(talk_card(cx).button, None, "not twice");
        if held {
            talk_held(&view, true, cx);
            talk_key_up("m", cx);
        }
        assert_eq!((phase(), opened(cx)), (Phase::Finishing, 1), "held: {held}");

        // Settings has the keyboard by now; the words go where they were meant to.
        let typed = view.read_with(cx, |this, cx| this.terms["b"].view.read(cx).was_typed_into());
        assert!(!typed && !focused(cx));
        talk_feed(&view, Update::Text(if held { String::new() } else { "said so far".into() }), cx);
        assert_eq!((talk_strip(&view, cx), talk_typed(&view, "a", cx), talk_typed(&view, "b", cx)), (None, true, false), "held: {held}");
        assert_eq!((opened(cx), talk_toasts(&view, cx)), (1, 0), "Settings stays");
        crate::voice::cancel();
        talk_tick(cx);
        cx.update(|window, cx| view.update(cx, |this, cx| this.close_overlay("settings", window, cx)));
        cx.run_until_parked();
    }
}

/// The room the words have, from left to right, and where the last of the dots after them ends, in pixels as designed
/// for zoom 1. The dots must be there.
fn talk_words_room(cx: &mut gpui::VisualTestContext) -> (f32, f32, f32) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor() * crate::settings::get().zoom;
        let small = |v: gpui::ScaledPixels| (v.0 / scale - 3.0).abs() < 0.5;
        let dots: Vec<_> = window.painted_quads().into_iter().filter(|q| small(q.bounds.size.width) && small(q.bounds.size.height)).collect();
        assert_eq!(dots.len(), 3, "the dots after the words");
        let room = dots[0].content_mask.bounds;
        let last = dots.iter().map(|q| (q.bounds.origin.x.0 + q.bounds.size.width.0) / scale).fold(0.0, f32::max);
        (room.origin.x.0 / scale, (room.origin.x.0 + room.size.width.0) / scale, last)
    })
}

#[test]
fn the_voice_settings_gear_keeps_its_place_and_the_words_end_before_it() {
    in_own_process_with_a_silent_voice("voice_gear_room");
}

#[gpui::test]
fn voice_gear_room(cx: &mut gpui::TestAppContext) {
    use super::voice_strip::Strip;
    use crate::voice::{DEFAULT_SHORTCUT, Phase, Update, phase};
    use gpui::{point, px, size};
    if !running_alone("voice_gear_room") { return; }
    let (view, cx) = open_talk_terminals(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));

    // Under the microphone question there is no gear, but its room (33 with the gap) stays: the question breaks
    // into lines as on a bar 33 narrower that is too small for one.
    talk_start(&view, "a", cx);
    talk_feed(&view, Update::Asking, cx);
    let height = |width: f32, cx: &mut gpui::VisualTestContext| {
        cx.simulate_resize(size(px(width), px(900.0)));
        cx.run_until_parked();
        let bar = talk_pill(cx).expect("the question is there").0;
        assert!((bar.size.width - (width - 32.0)).abs() <= 1.0, "{bar:?} in {width}");
        assert_eq!(cx.debug_bounds("voice-settings"), None, "asking, {width} wide");
        bar.size.height
    };
    for width in [275.0, 283.0, 291.0, 299.0, 307.0] {
        assert_eq!(height(width, cx), height(width - 33.0, cx), "{width} wide");
    }
    assert!(height(340.0, cx) < height(307.0, cx), "more room does take fewer lines");
    // Nor on the bar that keeps words to copy.
    cx.simulate_resize(size(px(1200.0), px(900.0)));
    view.update(cx, |this, cx| {
        this.talk.strip = Some(Strip::Kept("kept words".into()));
        cx.notify();
    });
    talk_settles(cx);
    assert!(talk_pill(cx).is_some() && cx.debug_bounds("voice-settings").is_none(), "kept text");
    crate::voice::cancel();
    talk_tick(cx);

    // At its usual place, and moved with the shortcut down, which has a second line under the words too.
    for moved in [false, true] {
        talk_focus(&view, "a", cx);
        if moved { cx.simulate_keystrokes(DEFAULT_SHORTCUT) } else { talk_run(&view, "voice.toggle", false, cx); }
        view.update(cx, |this, cx| {
            this.talk.place = moved.then_some(point(0.9, 0.2));
            cx.notify();
        });
        for zoom in [0.5, 1.0, 2.0] {
            cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.zoom = zoom, window, cx)));
            // The limit is the same at every zoom.
            for (width, there) in [(274.0, false), (275.0, true), (600.0, true)] {
                cx.simulate_resize(size(px(width * zoom), px(900.0)));
                cx.run_until_parked();
                let why = format!("{width} units wide at zoom {zoom}, moved: {moved}");
                let mut first = None;
                for words in ["", "a few words", &"w".repeat(5000)] {
                    talk_feed(&view, Update::Partial { committed: String::new(), tentative: words.into() }, cx);
                    // Sound after the words: the dots show where these end.
                    talk_feed(&view, Update::Level(0.5), cx);
                    let hint = view.read_with(cx, |this, _| this.voice_hint()).unwrap();
                    assert!(!moved || !hint.is_empty(), "{why}: a second line");
                    let strip = talk_card(cx);
                    let (left, right, last) = talk_words_room(cx);
                    assert_eq!(strip.button.is_some(), there, "{why}, the strip {:?}", strip.card);
                    // About 120: the border is a pixel at every zoom.
                    assert!(right - left >= 117.0 && last <= right + 0.5, "{why}: {} bytes end at {last} in {left} to {right}", words.len());
                    if let Some(gear) = strip.button {
                        assert!(gear.size.width >= 28.0 && gear.size.height >= 28.0, "{why}: {gear:?}");
                        assert!(right <= gear.origin.x && gear.origin.x + gear.size.width < strip.card.origin.x + strip.card.size.width, "{why}: words to {right}, {gear:?} in {:?}", strip.card);
                    }
                    let now = (strip.card, strip.button, left, right);
                    assert_eq!(*first.get_or_insert(now), now, "{why}: {} bytes move something", words.len());
                }
            }
        }
        // Finishing takes the gear, not its room.
        let (left, right, _) = talk_words_room(cx);
        talk_run(&view, "voice.toggle", false, cx);
        assert_eq!((phase(), talk_card(cx).button), (Phase::Finishing, None));
        let now = talk_words_room(cx);
        assert_eq!((now.0, now.1), (left, right), "finishing, moved: {moved}");
        crate::voice::cancel();
        talk_tick(cx);
    }
}

#[test]
fn only_a_whole_left_click_on_the_voice_settings_gear_does_anything_and_none_moves_the_bar() {
    in_own_process_with_a_silent_voice("voice_gear_presses");
}

#[gpui::test]
fn voice_gear_presses(cx: &mut gpui::TestAppContext) {
    use super::movable::{remember_voice, voice_place};
    use crate::voice::{Phase, phase};
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, point, px};
    if !running_alone("voice_gear_presses") { return; }
    cx.executor().allow_parking();
    let (view, cx) = open_talk_terminals(cx);
    let place = Some(point(0.25, 0.25));
    remember_voice(place);
    talk_start(&view, "b", cx);
    talk_focus(&view, "a", cx);
    let focused = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| view.read(cx).terms["a"].focus.is_focused(window));
    let open = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |this, _| this.overlays.iter().map(|o| o.id.clone()).collect::<Vec<_>>());
    let dragged = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |this, _| this.win_drag.is_some());
    let gear = talk_card(cx).button.expect("the gear is there");
    let home = talk_bar(cx);
    let position = point(px(gear.origin.x + gear.size.width / 2.0), px(gear.origin.y + gear.size.height / 2.0));
    let press = |button: MouseButton, click_count: usize, cx: &mut gpui::VisualTestContext| {
        cx.simulate_event(MouseDownEvent { position, modifiers: Modifiers::default(), button, click_count, first_mouse: false });
    };
    let release = |button: MouseButton, click_count: usize, cx: &mut gpui::VisualTestContext| {
        cx.simulate_event(MouseUpEvent { position, modifiers: Modifiers::default(), button, click_count });
    };

    // The pointer rests on it, long enough for its tip.
    cx.simulate_mouse_move(position, None, Modifiers::default());
    talk_later(1000, cx);
    assert_eq!((talk_card(cx).button, talk_bar(cx), focused(cx), phase()), (Some(gear), home, true, Phase::Listening), "hover");

    for button in [MouseButton::Right, MouseButton::Middle] {
        for count in [1, 2] {
            press(button, count, cx);
            assert!(focused(cx) && !dragged(cx), "{button:?} down, {count}");
            release(button, count, cx);
            assert_eq!((phase(), open(cx), focused(cx)), (Phase::Listening, vec![], true), "{button:?}, {count}");
            assert_eq!((talk_bar(cx), voice_place()), (home, place), "{button:?}, {count}");
        }
    }

    // The recording ends another way between press and release: that is no click any more.
    press(MouseButton::Left, 1, cx);
    assert_eq!((phase(), open(cx), focused(cx), dragged(cx)), (Phase::Listening, vec![], true, false), "only pressed");
    talk_run(&view, "voice.toggle", false, cx);
    assert_eq!(talk_card(cx).button, None);
    release(MouseButton::Left, 1, cx);
    assert_eq!((phase(), open(cx), focused(cx)), (Phase::Finishing, vec![], true), "let go while finishing");

    // A real double-click: its second press finds no gear, and is still not the bar's, which would forget its place.
    talk_start(&view, "b", cx);
    talk_focus(&view, "a", cx);
    assert_eq!(talk_card(cx).button, Some(gear));
    press(MouseButton::Left, 1, cx);
    assert!(focused(cx), "until it is let go");
    release(MouseButton::Left, 1, cx);
    assert_eq!((phase(), open(cx)), (Phase::Finishing, vec!["settings".to_owned()]));
    press(MouseButton::Left, 2, cx);
    assert!(!dragged(cx));
    release(MouseButton::Left, 2, cx);
    assert_eq!((phase(), talk_strip(&view, cx).as_deref()), (Phase::Finishing, Some("there/b")));
    assert_eq!((talk_bar(cx), voice_place()), (home, place), "after a double-click");
    crate::voice::cancel();
}

#[test]
fn the_voice_wave_asks_for_no_frame_once_it_is_gone_or_stands_still() {
    in_own_process_with_a_silent_voice("voice_wave_frames");
}

#[gpui::test]
fn voice_wave_frames(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, Update, phase};
    if !running_alone("voice_wave_frames") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let asked = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = asked.clone();
    let _watch = cx.update(|_, cx| cx.observe(&view, move |_, _| count.set(count.get() + 1)));
    // How often the window was to be drawn again in the next 20 looks.
    let frames = |cx: &mut gpui::VisualTestContext| {
        asked.set(0);
        for _ in 0..20 {
            talk_tick(cx);
        }
        asked.get()
    };
    frames(cx);
    assert_eq!(frames(cx), 0, "before any recording");

    let start = |cx: &mut gpui::VisualTestContext| {
        crate::voice::cancel();
        talk_tick(cx);
        talk_run(&view, "voice.toggle", false, cx);
        talk_feed(&view, Update::Level(0.5), cx);
        assert!(frames(cx) >= 15, "the wave moves");
        assert_eq!(phase(), Phase::Listening);
    };
    // The helper is still there each time, so the timer goes on.
    start(cx);
    talk_feed(&view, Update::Text("typed".into()), cx);
    talk_settles(cx);
    assert_eq!((talk_strip(&view, cx), frames(cx), phase()), (None, 0, Phase::Listening));
    start(cx);
    view.update(cx, |this, cx| this.terms["a"].view.update(cx, |t, _| t.lost = true));
    talk_feed(&view, Update::Text("kept".into()), cx);
    talk_settles(cx);
    assert_eq!((talk_strip(&view, cx).as_deref(), frames(cx), phase()), (Some("kept:kept"), 0, Phase::Listening));
    crate::voice::cancel();
    talk_tick(cx);
    assert_eq!((talk_strip(&view, cx).as_deref(), frames(cx)), (Some("kept:kept"), 0));

    // Esc, and a recording that ends elsewhere.
    for escape in [true, false] {
        start(cx);
        if escape { cx.simulate_keystrokes("escape") } else { crate::voice::cancel() }
        talk_tick(cx);
        talk_settles(cx);
        assert_eq!((talk_strip(&view, cx), frames(cx), phase()), (None, 0, Phase::Idle), "escape: {escape}");
    }

    // Reduced motion: a frame only for another level, and none while the text is coming.
    start(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    frames(cx);
    // Dots of sound that brought no words go after 3 s, with a frame of their own.
    frames(cx);
    assert_eq!(frames(cx), 0, "the same level");
    talk_feed(&view, Update::Level(1.0), cx);
    assert!(frames(cx) > 0, "a louder one");
    assert_eq!(frames(cx), 0);
    talk_run(&view, "voice.toggle", false, cx);
    assert_eq!(phase(), Phase::Finishing);
    frames(cx);
    assert_eq!(frames(cx), 0, "finishing");
    crate::voice::cancel();
}

/// The strip in a new frame, which may be on its way in or out, in the window's pixels, and how opaque it is.
fn talk_pill(cx: &mut gpui::VisualTestContext) -> Option<(gpui::Bounds<f32>, f32)> {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let (scale, zoom) = (window.scale_factor(), crate::settings::get().zoom);
        let popover = talk_fill();
        // Nothing else is of this colour, this round and this big.
        window.painted_quads().into_iter().rev().find_map(|q| {
            let (b, fill) = (q.bounds, q.background.as_solid()?);
            let like = (fill.h - popover.h).abs() < 0.001 && (fill.s - popover.s).abs() < 0.001 && (fill.l - popover.l).abs() < 0.001;
            (like && (q.corner_radii.top_left.0 / scale - 14.0 * zoom).abs() < 0.5 && b.size.height.0 / scale > 50.0 * zoom).then(|| {
                (gpui::bounds(gpui::point(b.origin.x.0 / scale, b.origin.y.0 / scale), gpui::size(b.size.width.0 / scale, b.size.height.0 / scale)), fill.a / popover.a)
            })
        })
    })
}

/// Where VADR-23 wants the pill once it is there: over `pane`, or in the window if there is none or it is too small.
fn talk_pill_place(pane: Option<gpui::Bounds<f32>>, cx: &mut gpui::VisualTestContext) -> gpui::Bounds<f32> {
    let zoom = crate::settings::get().zoom;
    let window = cx.update(|window, _| window.viewport_size());
    let pane = pane.filter(|p| p.size.width >= 280.0 * zoom && p.size.height >= 140.0 * zoom);
    let area_is_pane = pane.is_some();
    let area = pane.unwrap_or(gpui::bounds(gpui::point(0.0, 0.0), gpui::size(f32::from(window.width), f32::from(window.height))));
    let (width, height) = ((460.0 * zoom).min(area.size.width - 32.0 * zoom), 52.0 * zoom);
    let (x, y) = (area.origin.x + (area.size.width - width) / 2.0, area.origin.y + area.size.height - if area_is_pane { 72.0 } else { 109.0 } * zoom - height);
    // Never out of the window (VADR-28).
    let inside = |at: f32, room: f32| at.min(room).max(0.0);
    gpui::bounds(gpui::point(inside(x, f32::from(window.width) - width), inside(y, f32::from(window.height) - height)), gpui::size(width, height))
}

/// The same place, but for a pixel's rounding.
fn talk_same_place(a: gpui::Bounds<f32>, b: gpui::Bounds<f32>) -> bool {
    [a.origin.x - b.origin.x, a.origin.y - b.origin.y, a.size.width - b.size.width, a.size.height - b.size.height].iter().all(|d| d.abs() <= 1.0)
}

/// Where `slot` was last drawn.
fn talk_pane(view: &gpui::Entity<super::AppWindow>, slot: &str, cx: &mut gpui::VisualTestContext) -> gpui::Bounds<f32> {
    let b = view.read_with(cx, |this, _| this.bounds.borrow()[slot]);
    gpui::bounds(gpui::point(b.origin.x.into(), b.origin.y.into()), gpui::size(b.size.width.into(), b.size.height.into()))
}

/// A recording for `slot`'s terminal, whatever went on before.
fn talk_start(view: &gpui::Entity<super::AppWindow>, slot: &str, cx: &mut gpui::VisualTestContext) {
    crate::voice::cancel();
    talk_focus(view, slot, cx);
    let reply = talk_run(view, "voice.toggle", false, cx);
    assert!(reply.get("error").is_none(), "{slot}: {reply}");
}

#[test]
fn the_voice_pill_floats_over_its_own_pane_and_keeps_its_size_whatever_is_said() {
    in_own_process_with_a_silent_voice("voice_pill_place");
}

#[gpui::test]
fn voice_pill_place(cx: &mut gpui::TestAppContext) {
    use super::voice_strip::Strip;
    use crate::voice::{Phase, Update, phase};
    use gpui::{px, size};
    if !running_alone("voice_pill_place") { return; }
    let (view, cx) = open_talk_terminals(cx);
    for slot in ["a", "b"] {
        talk_start(&view, slot, cx);
        talk_settles(cx);
        // Finished phrases are typed there, and nowhere else.
        let other = if slot == "a" { "b" } else { "a" };
        talk_sent(&view, other, cx);
        let pane = talk_pane(&view, slot, cx);
        let first = talk_pill(cx).unwrap().0;
        assert_eq!((first.size.width, first.size.height), (460.0, 52.0));
        assert!(talk_same_place(first, talk_pill_place(Some(pane), cx)), "{slot}: {first:?} over {pane:?}");
        // No words, few, many, and one that has no place to break.
        let button = talk_card(cx).button;
        assert!(button.is_some());
        for (committed, tentative) in [("", ""), ("a few words", "and more"), (&*"word ".repeat(2000), ""), (&*"w".repeat(5000), ""), ("", &*"w".repeat(5000)), ("one\nand\r\ntwo", "\n")] {
            talk_feed(&view, Update::Partial { committed: committed.into(), tentative: tentative.into() }, cx);
            assert_eq!(talk_pill(cx).unwrap().0, first, "{slot}: {} bytes", committed.len() + tentative.len());
            assert_eq!(talk_card(cx).button, button);
        }
        talk_run(&view, "voice.toggle", false, cx);
        assert_eq!(phase(), Phase::Finishing);
        assert_eq!(talk_pill(cx).unwrap().0, first, "finishing");
        assert!(talk_sent(&view, other, cx).is_empty());
    }

    // Around the smallest pane it goes over, and windows too small for anything.
    talk_start(&view, "a", cx);
    let mut over = [0, 0];
    let sizes = (550..=580).map(|w| (w as f32, 900.0, 1.0)).chain((130..=150).map(|h| (900.0, h as f32, 1.0))).chain((1100..=1160).step_by(4).map(|w| (w as f32, 900.0, 2.0)));
    for (width, height, zoom) in sizes.chain([(320.0, 200.0, 1.0), (200.0, 150.0, 1.0), (120.0, 110.0, 1.0), (300.0, 260.0, 2.0), (1200.0, 900.0, 2.0), (1200.0, 900.0, 0.5)]) {
        if crate::settings::get().zoom != zoom {
            cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.zoom = zoom, window, cx)));
        }
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
        talk_settles(cx);
        let (pane, pill) = (talk_pane(&view, "a", cx), talk_pill(cx).unwrap_or_else(|| panic!("no pill, {width} x {height} at zoom {zoom}")).0);
        over[usize::from(pane.size.width >= 280.0 * zoom && pane.size.height >= 140.0 * zoom)] += 1;
        assert!(talk_same_place(pill, talk_pill_place(Some(pane), cx)), "{pill:?} over {pane:?}, {width} x {height} at zoom {zoom}");
    }
    assert!(over[0] > 5 && over[1] > 5, "both sides of the limit: {over:?}");
    for (width, height) in [(40.0, 30.0), (20.0, 20.0), (1.0, 1.0)] {
        cx.simulate_resize(size(px(width), px(height)));
        talk_settles(cx);
    }

    // Kept text: in the window, and no more than three lines of it.
    cx.simulate_resize(size(px(1200.0), px(900.0)));
    cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.zoom = 1.0, window, cx)));
    let mut heights = Vec::new();
    for text in ["kept".to_owned(), "word ".repeat(2000), "w".repeat(5000), "one\n".repeat(50)] {
        view.update(cx, |this, cx| {
            this.talk.strip = Some(Strip::Kept(text));
            cx.notify();
        });
        talk_settles(cx);
        let pill = talk_pill(cx).unwrap().0;
        assert_eq!((pill.origin.x, pill.origin.y + pill.size.height, pill.size.width), (370.0, 791.0, 460.0));
        heights.push(pill.size.height);
    }
    // 22 px around, a line that says why, and the text's own.
    assert!(heights[0] >= 52.0 && heights[1] > heights[0] && heights.iter().all(|h| *h <= 22.0 + 4.0 * 18.0 + 1.0), "{heights:?}");
    crate::voice::cancel();
}

#[test]
fn the_voice_pill_covers_neither_of_the_last_two_rows_of_its_terminal() {
    in_own_process_with_a_silent_voice("voice_pill_rows");
}

#[gpui::test]
fn voice_pill_rows(cx: &mut gpui::TestAppContext) {
    use gpui::{px, size};
    if !running_alone("voice_pill_rows") { return; }
    let (view, cx) = open_talk_terminals(cx);
    talk_start(&view, "a", cx);
    let mut covered = Vec::new();
    // Every way the rows can fall into the pane's height.
    for height in 870..=900 {
        cx.simulate_resize(size(px(1200.0), px(height as f32)));
        talk_settles(cx);
        let (pane, pill) = (talk_pane(&view, "a", cx), talk_pill(cx).unwrap().0);
        let row = cx.update(|window, _| f32::from(crate::terminal::cell_size(window).height));
        let padding = crate::settings::get().terminal_padding[1];
        let rows = ((pane.size.height - 2.0 * padding) / row).floor();
        // As `paint_grid` does it: half of what is left is above them.
        let spare = pane.size.height - 2.0 * padding - rows * row;
        let last_two = pane.origin.y + padding + (spare / 2.0).floor() + (rows - 2.0) * row;
        let over = pill.origin.y + pill.size.height - last_two;
        if over > 0.0 {
            covered.push((height, over));
        }
    }
    crate::voice::cancel();
    assert!(covered.is_empty(), "window height and the pixels of the second last row that are covered: {covered:?}");
}

#[test]
fn the_voice_pill_goes_to_the_window_when_its_terminal_is_not_on_screen() {
    in_own_process_with_a_silent_voice("voice_pill_without_its_pane");
}

#[gpui::test]
fn voice_pill_without_its_pane(cx: &mut gpui::TestAppContext) {
    use crate::model::Tab;
    use crate::voice::{Phase, Update, phase};
    if !running_alone("voice_pill_without_its_pane") { return; }
    // The tabs are not in the middle of the window.
    let (view, cx) = open_talk_window(cx, serde_json::json!({"id": "root", "type": "row", "children": [
        {"id": "main", "type": "block", "content": {"tab": "active"}},
        {"id": "side", "type": "block", "content": {"terminal": "there/side"}},
    ]}));
    let change = |cx: &mut gpui::VisualTestContext, f: &dyn Fn(&mut super::AppWindow)| {
        cx.update(|window, cx| view.update(cx, |this, cx| {
            f(this);
            this.sync(window, cx);
            cx.notify();
        }));
        cx.run_until_parked();
    };
    change(cx, &|this| {
        this.model.add_space("s1", "one", "", Tab::new("a", "a", "pa", "t1"));
        this.model.add_tab("s1", Tab::new("b", "b", "pb", "t2"));
        assert!(this.model.split("pa", crate::layout::Axis::Row, "pc", "t3"));
        this.model.select_tab("a");
    });
    talk_start(&view, "pa", cx);
    talk_settles(cx);
    let pane = talk_pane(&view, "pa", cx);
    let (over, window) = (talk_pill_place(Some(pane), cx), talk_pill_place(None, cx));
    assert!((over.origin.x - window.origin.x).abs() > 50.0, "two places: {over:?} and {window:?}");
    let at = |place, cx: &mut gpui::VisualTestContext| {
        let (pill, opaque) = talk_pill(cx).expect("it is there");
        assert_eq!((opaque, phase()), (1.0, Phase::Listening), "it does not come in again");
        assert!(talk_same_place(pill, place), "{pill:?}, not {place:?}");
    };
    at(over, cx);
    change(cx, &|this| assert!(this.model.select_tab("b")));
    at(window, cx);
    change(cx, &|this| assert!(this.model.select_tab("a")));
    at(over, cx);
    change(cx, &|this| { this.model.remove_pane("pa"); });
    assert!(view.read_with(cx, |this, _| !this.terms.contains_key("pa")));
    at(window, cx);
    talk_feed(&view, Update::Text("said before".into()), cx);
    assert_eq!(talk_strip(&view, cx).as_deref(), Some("kept:said before"));
    // As high as that text needs.
    let (kept, opaque) = talk_pill(cx).unwrap();
    assert_eq!((kept.origin.x, kept.origin.y + kept.size.height, kept.size.width, opaque), (window.origin.x, window.origin.y + window.size.height, window.size.width, 1.0));
    crate::voice::cancel();
}

#[test]
fn the_voice_pill_comes_and_goes_without_taking_clicks_or_keeping_words() {
    in_own_process_with_a_silent_voice("voice_pill_comes_and_goes");
}

#[gpui::test]
fn voice_pill_comes_and_goes(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, Update, phase};
    use gpui::{Modifiers, point, px};
    if !running_alone("voice_pill_comes_and_goes") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let later = |ms: u64, cx: &mut gpui::VisualTestContext| {
        cx.executor().advance_clock(std::time::Duration::from_millis(ms));
        cx.run_until_parked();
    };
    let focused = |slot: &str, cx: &mut gpui::VisualTestContext| cx.update(|window, cx| view.read(cx).terms[slot].focus.is_focused(window));
    let empty = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |this, _| this.talk.holds_no_words());
    let rest = |slot: &str, cx: &mut gpui::VisualTestContext| {
        let pane = talk_pane(&view, slot, cx);
        talk_pill_place(Some(pane), cx)
    };
    // From a fifth of its strength and 8 px low, up and in, in 180 ms.
    let comes_in = |slot: &str, cx: &mut gpui::VisualTestContext| {
        let rest = rest(slot, cx);
        let (mut was, mut opaque) = talk_pill(cx).expect("drawn at once");
        assert!((opaque - 0.2).abs() < 0.01 && (was.origin.y - rest.origin.y - 8.0).abs() <= 1.0, "{opaque} at {was:?}, to rest at {rest:?}");
        assert_eq!((was.size.width, was.size.height), (rest.size.width, rest.size.height));
        for step in 1..=18 {
            later(10, cx);
            let (now, more) = talk_pill(cx).unwrap();
            assert!(more >= opaque && now.origin.y <= was.origin.y && now.origin.x == was.origin.x && now.size == was.size, "{} ms: {opaque} to {more}, {was:?} to {now:?}", step * 10);
            assert!(step == 18 || more < 1.0, "there after {} ms already", step * 10);
            (was, opaque) = (now, more);
        }
        assert!(opaque == 1.0 && talk_same_place(was, rest), "{opaque} at {was:?}, not {rest:?}");
        later(500, cx);
        assert_eq!(talk_pill(cx), Some((was, 1.0)), "it stays");
    };
    talk_start(&view, "a", cx);
    comes_in("a", cx);

    // It fades where it was, and what is clicked is what is under it, its button's place too.
    talk_feed(&view, Update::Partial { committed: "secret words".into(), tentative: String::new() }, cx);
    let button = talk_card(cx).button.unwrap();
    cx.update(|window, cx| view.read(cx).terms["b"].focus.clone().focus(window, cx));
    let (there, _) = talk_pill(cx).unwrap();
    talk_feed(&view, Update::Text("secret words".into()), cx);
    let mut opaque = talk_pill(cx).expect("it does not just vanish").1;
    assert!(opaque > 0.9);
    for step in 1..=14 {
        later(10, cx);
        if step == 5 {
            let at = point(px(button.origin.x + button.size.width / 2.0), px(button.origin.y + button.size.height / 2.0));
            cx.simulate_click(at, Modifiers::default());
            assert!(focused("a", cx), "the click went to the terminal");
            assert!(view.read_with(cx, |this, _| this.overlays.is_empty()), "not to the button");
            assert_eq!(phase(), Phase::Listening, "nor did it stop anything");
        }
        match talk_pill(cx) {
            Some((pill, less)) => {
                assert!(step < 14 && less < opaque && pill == there, "{} ms: {opaque} to {less}, at {pill:?}", step * 10);
                opaque = less;
            }
            None => assert_eq!(step, 14, "gone after {} ms", step * 10),
        }
    }
    assert!(empty(cx), "its words are gone too");
    crate::voice::cancel();
    talk_tick(cx);

    // Kept text dismissed: its buttons are only pictures from then on.
    view.update(cx, |this, cx| {
        this.talk.strip = Some(super::voice_strip::Strip::Kept("kept words".into()));
        cx.notify();
    });
    talk_settles(cx);
    let pill = talk_pill(cx).unwrap().0;
    let buttons: Vec<_> = talk_boxes(cx).into_iter().filter(|b| b.size.width > px(30.0) && b.size.width < px(120.0) && b.size.height < px(40.0) && f32::from(b.left()) > pill.origin.x && f32::from(b.right()) < pill.origin.x + pill.size.width && f32::from(b.top()) > pill.origin.y).collect();
    assert!(buttons.len() >= 2, "{buttons:?}");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
    view.update(cx, |this, cx| {
        this.talk.strip = None;
        cx.notify();
    });
    cx.run_until_parked();
    for button in buttons {
        assert!(talk_pill(cx).is_some());
        cx.simulate_click(button.center(), Modifiers::default());
    }
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("before"));
    later(140, cx);
    assert_eq!(talk_pill(cx), None);
    assert!(empty(cx));

    // Esc, then a new recording while the last pill still fades: it comes in anew, over the other pane, and stays.
    talk_start(&view, "a", cx);
    talk_feed(&view, Update::Partial { committed: "old words".into(), tentative: String::new() }, cx);
    talk_settles(cx);
    cx.simulate_keystrokes("escape");
    assert!(talk_pill(cx).is_some());
    later(70, cx);
    assert!(talk_pill(cx).is_some_and(|(_, opaque)| opaque < 0.6) && !empty(cx));
    talk_start(&view, "b", cx);
    comes_in("b", cx);
    assert_eq!((phase(), talk_strip(&view, cx).as_deref()), (Phase::Listening, Some("there/b")));

    // Reduced motion: there at once, and gone at once.
    cx.simulate_keystrokes("escape");
    talk_settles(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    talk_start(&view, "a", cx);
    let (pill, opaque) = talk_pill(cx).unwrap();
    let place = rest("a", cx);
    assert!(opaque == 1.0 && talk_same_place(pill, place), "{opaque} at {pill:?}, not {place:?}");
    talk_feed(&view, Update::Text("said".into()), cx);
    assert_eq!(talk_pill(cx), None);
    assert!(empty(cx));
    crate::voice::cancel();
}

#[test]
fn enter_while_talking_stops_the_recording_and_sends_what_was_said() {
    in_own_process_with_a_silent_voice("voice_enter");
}

#[gpui::test]
fn voice_enter(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, Update, phase};
    if !running_alone("voice_enter") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let sent = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |this, cx| this.terms["a"].view.read(cx).sent.borrow().clone());
    talk_run(&view, "voice.toggle", false, cx);
    cx.simulate_keystrokes("enter");
    talk_enter_repeat(cx);
    assert_eq!((phase(), sent(cx).len()), (Phase::Finishing, 0), "Enter and its repeat are voice's");
    talk_feed(&view, Update::Text("hello".into()), cx);
    assert_eq!(sent(cx), [b"hello ".to_vec()], "pasted, not sent yet");
    cx.executor().advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    assert_eq!(sent(cx), [b"hello ".to_vec(), b"\r".to_vec()]);
    crate::voice::cancel();
}

/// What `slot`'s program got since the last look, one entry a send.
fn talk_sent(view: &gpui::Entity<super::AppWindow>, slot: &str, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    view.read_with(cx, |this, cx| this.terms[slot].view.read(cx).sent.take()).into_iter().map(|bytes| String::from_utf8(bytes).unwrap()).collect()
}

fn talk_later(ms: u64, cx: &mut gpui::VisualTestContext) {
    cx.executor().advance_clock(std::time::Duration::from_millis(ms));
    cx.run_until_parked();
}

fn talk_enter_up(cx: &mut gpui::VisualTestContext) {
    cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
}

/// The recording ends with `update`, and the recorder is idle as it is then.
fn talk_ends(view: &gpui::Entity<super::AppWindow>, update: crate::voice::Update, cx: &mut gpui::VisualTestContext) {
    talk_feed(view, update, cx);
    crate::voice::cancel();
}

#[test]
fn enter_is_only_voices_when_it_is_plain_and_in_the_terminal_that_gets_the_words() {
    in_own_process_with_a_silent_voice("voice_enter_whose");
}

#[gpui::test]
fn voice_enter_whose(cx: &mut gpui::TestAppContext) {
    use crate::voice::{DEFAULT_SHORTCUT, Phase, Update, phase};
    use gpui::EntityInputHandler as _;
    if !running_alone("voice_enter_whose") { return; }
    cx.update(gpui_base::init);
    let (view, cx) = open_talk_terminals(cx);
    let focus = |slot: &str, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| view.read(cx).terms[slot].focus.clone().focus(window, cx));
        cx.run_until_parked();
    };
    // Said without voice's Enter: pasted, and nothing after it.
    let only_typed = |why: &str, cx: &mut gpui::VisualTestContext| {
        assert_eq!((phase(), talk_strip(&view, cx).as_deref()), (Phase::Listening, Some("there/a")), "{why}");
        talk_sent(&view, "a", cx);
        talk_ends(&view, Update::Text("said".into()), cx);
        talk_later(500, cx);
        assert_eq!(talk_sent(&view, "a", cx), ["said "], "{why}");
        talk_enter_up(cx);
    };

    // With no recording and with one, the other combinations are the program's.
    let modified = ["shift-enter", "ctrl-enter", "alt-enter", "ctrl-shift-enter", "ctrl-alt-enter"];
    let mut idle = Vec::new();
    for keys in modified {
        cx.simulate_keystrokes(keys);
        talk_enter_up(cx);
        idle.push(talk_sent(&view, "a", cx));
    }
    assert!(idle.iter().all(|sent| sent.len() == 1), "{idle:?}");
    cx.simulate_keystrokes("enter");
    talk_enter_up(cx);
    assert_eq!(talk_sent(&view, "a", cx), ["\r"], "no recording");
    talk_start(&view, "a", cx);
    for (keys, idle) in modified.iter().zip(&idle) {
        cx.simulate_keystrokes(keys);
        talk_enter_up(cx);
        assert_eq!((phase(), &talk_sent(&view, "a", cx)), (Phase::Listening, idle), "{keys}");
    }
    only_typed("other combinations", cx);

    // The shortcut held: Enter comes with its modifiers, or without if they are let go first.
    let with_shortcut = DEFAULT_SHORTCUT.replace("-m", "-enter");
    assert_ne!(with_shortcut, DEFAULT_SHORTCUT);
    for keys in [with_shortcut.as_str(), "enter"] {
        talk_focus(&view, "a", cx);
        cx.simulate_keystrokes(DEFAULT_SHORTCUT);
        // Only some of them: not that.
        cx.simulate_keystrokes("shift-enter");
        assert_eq!((phase(), talk_sent(&view, "a", cx).len()), (Phase::Listening, 1), "{keys}");
        for _ in 0..3 {
            cx.simulate_keystrokes(keys);
            cx.simulate_keystrokes(DEFAULT_SHORTCUT);
        }
        assert_eq!((phase(), talk_strip(&view, cx).as_deref()), (Phase::Finishing, Some("there/a")), "{keys}");
        talk_held(&view, true, cx);
        talk_key_up("enter", cx);
        talk_key_up("m", cx);
        cx.simulate_modifiers_change(gpui::Modifiers::default());
        talk_later(500, cx);
        assert!(talk_sent(&view, "a", cx).is_empty(), "{keys}: nothing before the words");
        talk_ends(&view, Update::Text("said".into()), cx);
        talk_later(500, cx);
        assert_eq!(talk_sent(&view, "a", cx), ["said ", "\r"], "{keys}");
    }

    // Another terminal has the keyboard, then a find field, then a popup.
    talk_start(&view, "a", cx);
    focus("b", cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(talk_sent(&view, "b", cx), ["\r"], "Enter is for the terminal it was pressed in");
    only_typed("another terminal", cx);
    assert!(talk_sent(&view, "b", cx).is_empty());

    talk_start(&view, "a", cx);
    cx.update(|window, cx| {
        let term = view.read(cx).terms["a"].view.clone();
        term.update(cx, |t, cx| t.open_search(window, cx));
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    assert!(talk_sent(&view, "a", cx).is_empty(), "Enter finds the next");
    only_typed("the find field", cx);
    cx.simulate_keystrokes("escape");
    assert!(talk_sent(&view, "a", cx).is_empty(), "Esc closes the find field");

    talk_start(&view, "a", cx);
    cx.update(|window, cx| view.update(cx, |this, cx| this.open_overlay("top".into(), serde_json::json!({"kind": "popup"}), window, cx)));
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    assert!(talk_sent(&view, "a", cx).is_empty());
    only_typed("a popup", cx);
    cx.update(|window, cx| view.update(cx, |this, cx| this.close_overlay("top", window, cx)));

    // An input method is composing: its Enter takes the word, and voice goes on.
    talk_start(&view, "a", cx);
    let compose = |text: &str, cx: &mut gpui::VisualTestContext| cx.update(|window, cx| {
        let term = view.read(cx).terms["a"].view.clone();
        term.update(cx, |t, cx| t.replace_and_mark_text_in_range(None, text, None, window, cx));
    });
    compose("に", cx);
    assert!(view.read_with(cx, |this, cx| this.terms["a"].view.read(cx).composing()));
    cx.simulate_keystrokes("enter");
    assert_eq!(phase(), Phase::Listening);
    // Done composing, it is voice's again.
    compose("", cx);
    talk_enter_up(cx);
    talk_sent(&view, "a", cx);
    cx.simulate_keystrokes("enter");
    assert_eq!((phase(), talk_sent(&view, "a", cx).len()), (Phase::Finishing, 0));
    crate::voice::cancel();
    talk_tick(cx);
    talk_enter_up(cx);

    // The system is asking for the microphone: nothing was said to send.
    talk_start(&view, "a", cx);
    talk_feed(&view, Update::Asking, cx);
    cx.simulate_keystrokes("enter");
    assert_eq!((phase(), talk_strip(&view, cx).as_deref()), (Phase::Listening, Some("there/a")));
    talk_ends(&view, Update::Allowed, cx);
    talk_enter_up(cx);
    talk_sent(&view, "a", cx);
    talk_later(500, cx);
    assert!(talk_sent(&view, "a", cx).is_empty());
}

#[test]
fn voices_enter_is_sent_once_however_often_and_long_it_is_pressed() {
    in_own_process_with_a_silent_voice("voice_enter_once");
}

#[gpui::test]
fn voice_enter_once(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, Update, phase};
    if !running_alone("voice_enter_once") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let said = || Update::Text("said".into());

    // Held down until long after the words went out.
    talk_start(&view, "a", cx);
    cx.simulate_keystrokes("enter");
    for _ in 0..4 {
        talk_enter_repeat(cx);
    }
    talk_ends(&view, said(), cx);
    for _ in 0..20 {
        talk_enter_repeat(cx);
        talk_later(30, cx);
    }
    assert_eq!(talk_sent(&view, "a", cx), ["said ", "\r"]);
    talk_enter_up(cx);
    cx.simulate_keystrokes("enter");
    talk_enter_up(cx);
    assert_eq!(talk_sent(&view, "a", cx), ["\r"], "the next one is the terminal's");

    // Pressed several times, also when the recording was ended by the shortcut.
    for toggled in [false, true] {
        talk_start(&view, "a", cx);
        if toggled {
            talk_run(&view, "voice.toggle", false, cx);
        }
        for _ in 0..3 {
            cx.simulate_keystrokes("enter");
            talk_enter_up(cx);
        }
        assert_eq!(phase(), Phase::Finishing);
        talk_ends(&view, said(), cx);
        talk_later(500, cx);
        assert_eq!(talk_sent(&view, "a", cx), ["said ", "\r"], "toggled: {toggled}");
    }

    // The window lost the keyboard before the key came up. The words are still sent, and the next Enter works.
    for early in [true, false] {
        talk_start(&view, "a", cx);
        cx.simulate_keystrokes("enter");
        if early {
            talk_ends(&view, said(), cx);
        }
        cx.deactivate_window();
        cx.run_until_parked();
        if !early {
            assert_eq!(phase(), Phase::Finishing);
            talk_ends(&view, said(), cx);
        }
        talk_later(500, cx);
        assert_eq!(talk_sent(&view, "a", cx), ["said ", "\r"], "early: {early}");
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        assert_eq!(talk_sent(&view, "a", cx), ["\r"], "early: {early}");
        talk_enter_up(cx);
    }

    // Esc takes it back, and the next recording knows nothing of it.
    talk_start(&view, "a", cx);
    cx.simulate_keystrokes("enter");
    talk_enter_up(cx);
    cx.simulate_keystrokes("escape");
    assert_eq!((phase(), talk_strip(&view, cx)), (Phase::Idle, None));
    talk_feed(&view, said(), cx);
    talk_later(500, cx);
    assert!(talk_sent(&view, "a", cx).is_empty());
    talk_start(&view, "a", cx);
    talk_ends(&view, said(), cx);
    talk_later(500, cx);
    assert_eq!(talk_sent(&view, "a", cx), ["said "], "nobody pressed Enter this time");
}

#[test]
fn voices_enter_is_not_sent_without_words_or_after_anything_went_wrong() {
    in_own_process_with_a_silent_voice("voice_enter_not_sent");
}

#[gpui::test]
fn voice_enter_not_sent(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, Update, phase};
    if !running_alone("voice_enter_not_sent") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let enter = |cx: &mut gpui::VisualTestContext| {
        talk_start(&view, "a", cx);
        cx.simulate_keystrokes("enter");
        talk_enter_up(cx);
        assert_eq!(phase(), Phase::Finishing);
    };
    for nothing in ["", " \r\n", "\u{1b}\t\u{2028}"] {
        enter(cx);
        talk_ends(&view, Update::Text(nothing.into()), cx);
        talk_later(500, cx);
        assert_eq!((talk_sent(&view, "a", cx).len(), talk_strip(&view, cx), talk_toasts(&view, cx)), (0, None, 0), "{nothing:?}");
    }
    // An error, or the helper's end, with some of the words or none: what there is may be half a command.
    for (text, typed) in [("", &[][..]), ("rm -rf", &["rm -rf "][..])] {
        enter(cx);
        talk_ends(&view, Update::Failed { reason: "The speech helper stopped".into(), text: text.into() }, cx);
        talk_later(500, cx);
        assert_eq!((talk_sent(&view, "a", cx), talk_toasts(&view, cx)), (typed.iter().map(|s| s.to_string()).collect(), 1), "{text:?}");
    }
    // Cancelled from elsewhere.
    enter(cx);
    crate::voice::cancel();
    talk_later(500, cx);
    assert_eq!((talk_sent(&view, "a", cx).len(), talk_strip(&view, cx)), (0, None));
    // The terminal is gone: the words are kept, and no Enter comes later, when it is back.
    for failed in [false, true] {
        enter(cx);
        view.update(cx, |this, cx| this.terms["a"].view.update(cx, |t, _| t.lost = true));
        let text = "kept words".to_owned();
        talk_ends(&view, if failed { Update::Failed { reason: "stopped".into(), text } } else { Update::Text(text) }, cx);
        assert_eq!(talk_strip(&view, cx).as_deref(), Some("kept:kept words"));
        talk_focus(&view, "a", cx);
        talk_later(500, cx);
        for slot in ["a", "b"] {
            assert!(talk_sent(&view, slot, cx).is_empty(), "{slot}, failed: {failed}");
        }
        cx.simulate_keystrokes("enter");
        assert_eq!(talk_sent(&view, "a", cx), ["\r"], "with kept text there, Enter is the terminal's");
        talk_enter_up(cx);
        talk_toasts(&view, cx);
    }
}

#[test]
fn voices_enter_waits_and_is_dropped_if_anything_happened_meanwhile() {
    in_own_process_with_a_silent_voice("voice_enter_gap");
}

#[gpui::test]
fn voice_enter_gap(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, Update, phase};
    if !running_alone("voice_enter_gap") { return; }
    let (view, cx) = open_talk_terminals(cx);
    // Sent with line breaks in it, which would each run what is before them.
    let send = |cx: &mut gpui::VisualTestContext| {
        talk_start(&view, "a", cx);
        cx.simulate_keystrokes("enter");
        talk_enter_up(cx);
        talk_ends(&view, Update::Text("echo one\necho two\r\nand three\r".into()), cx);
        assert_eq!(talk_sent(&view, "a", cx), ["echo one echo two  and three "], "one line, and nothing runs yet");
    };
    send(cx);
    talk_later(199, cx);
    assert!(talk_sent(&view, "a", cx).is_empty(), "too early: it would be part of the paste");
    talk_later(1, cx);
    assert_eq!(talk_sent(&view, "a", cx), ["\r"]);
    talk_later(1000, cx);
    assert!(talk_sent(&view, "a", cx).is_empty());

    // Hints opened meanwhile close for it, and it goes out once.
    send(cx);
    talk_later(100, cx);
    let a = view.read_with(cx, |this, _| this.terms["a"].view.clone());
    a.update(cx, |t, cx| t.printed("1a2b3c4", cx));
    cx.run_until_parked();
    cx.update(|window, cx| a.update(cx, |t, cx| t.toggle_hints(window, cx)));
    cx.run_until_parked();
    assert!(!a.update(cx, |t, _| t.type_text("x")), "hints are open");
    talk_later(99, cx);
    assert!(talk_sent(&view, "a", cx).is_empty());
    talk_later(1, cx);
    assert_eq!(talk_sent(&view, "a", cx), ["\r"]);
    assert!(!a.update(cx, |t, cx| t.close_hints(cx)), "the Enter closed them");
    talk_later(1000, cx);
    assert!(talk_sent(&view, "a", cx).is_empty());

    // Typed on, or Esc.
    for keys in ["x", "backspace", "escape", "shift-enter"] {
        send(cx);
        talk_later(100, cx);
        cx.simulate_keystrokes(keys);
        assert_eq!(talk_sent(&view, "a", cx).len(), 1, "{keys} reaches the terminal");
        talk_enter_up(cx);
        talk_later(500, cx);
        assert!(talk_sent(&view, "a", cx).is_empty(), "{keys}: what is there now is not what was said");
    }
    // Typed in the other terminal: not its business.
    send(cx);
    cx.update(|window, cx| view.read(cx).terms["b"].focus.clone().focus(window, cx));
    cx.simulate_keystrokes("x");
    talk_later(500, cx);
    assert_eq!((talk_sent(&view, "a", cx), talk_sent(&view, "b", cx).len()), (vec!["\r".to_owned()], 1));

    for how in ["lost", "ended"] {
        send(cx);
        talk_later(100, cx);
        view.update(cx, |this, cx| this.terms["a"].view.update(cx, |t, _| if how == "lost" { t.lost = true } else { t.ended = Some("exited".into()) }));
        talk_later(500, cx);
        assert!(talk_sent(&view, "a", cx).is_empty(), "{how}");
    }

    // Talking on: the first text is still sent, and the second is not before it is asked for.
    send(cx);
    talk_later(100, cx);
    talk_start(&view, "a", cx);
    talk_later(500, cx);
    assert_eq!((talk_sent(&view, "a", cx), phase()), (vec!["\r".to_owned()], Phase::Listening));
    talk_ends(&view, Update::Text("more".into()), cx);
    talk_later(500, cx);
    assert_eq!(talk_sent(&view, "a", cx), ["more "]);

    // Its pane closed within the wait.
    send(cx);
    let term = view.read_with(cx, |this, _| this.terms["b"].view.clone());
    cx.update(|window, cx| view.update(cx, |this, cx| {
        let gone = this.terms.remove("a");
        drop(gone);
        this.focus.focus(window, cx);
    }));
    talk_later(500, cx);
    assert!(term.read_with(cx, |t, _| t.sent.take()).is_empty());
}

/// `committed` after a pause, with nothing tentative.
fn talk_said(view: &gpui::Entity<super::AppWindow>, committed: &str, cx: &mut gpui::VisualTestContext) {
    talk_feed(view, crate::voice::Update::Partial { committed: committed.into(), tentative: String::new() }, cx);
}

#[test]
fn each_finished_phrase_is_typed_at_the_pause_and_the_end_deals_with_the_rest_only() {
    in_own_process_with_a_silent_voice("voice_phrases");
}

#[gpui::test]
fn voice_phrases(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, Update, phase};
    if !running_alone("voice_phrases") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let failed = |text: &str| Update::Failed { reason: "stopped".into(), text: text.into() };

    talk_start(&view, "a", cx);
    talk_said(&view, "one", cx);
    assert_eq!(talk_sent(&view, "a", cx), ["one "]);
    // The same again, and words not finished yet: nothing to type.
    talk_said(&view, "one", cx);
    talk_feed(&view, Update::Partial { committed: "one".into(), tentative: "tw".into() }, cx);
    assert!(talk_sent(&view, "a", cx).is_empty());
    // Several at once, with the other terminal in front.
    talk_focus(&view, "b", cx);
    talk_said(&view, "one two three", cx);
    assert_eq!(talk_sent(&view, "a", cx), ["two three "]);
    talk_ends(&view, Update::Text("one two three four".into()), cx);
    talk_later(500, cx);
    assert_eq!((talk_sent(&view, "a", cx), talk_sent(&view, "b", cx).len(), talk_strip(&view, cx)), (vec!["four ".to_owned()], 0, None));

    // A new recording starts from nothing; one that ends with nothing more types nothing.
    for end in [Update::Text("one".into()), failed("one")] {
        talk_start(&view, "a", cx);
        talk_said(&view, "one", cx);
        assert_eq!(talk_sent(&view, "a", cx), ["one "]);
        talk_ends(&view, end, cx);
        talk_later(500, cx);
        assert_eq!((talk_sent(&view, "a", cx).len(), talk_strip(&view, cx)), (0, None));
    }
    // A failure carries everything again: only the rest is typed.
    talk_start(&view, "a", cx);
    talk_said(&view, "one", cx);
    talk_ends(&view, failed("one two"), cx);
    assert_eq!(talk_sent(&view, "a", cx), ["one ", "two "]);
    talk_toasts(&view, cx);
    // Esc drops only what is not typed.
    talk_start(&view, "a", cx);
    talk_said(&view, "one", cx);
    cx.simulate_keystrokes("escape");
    talk_said(&view, "one two", cx);
    talk_later(500, cx);
    assert_eq!((talk_sent(&view, "a", cx), talk_strip(&view, cx), phase()), (vec!["one ".to_owned()], None, Phase::Idle));

    // Enter with nothing left to type: 200 ms after the last text, and dropped if something came between.
    for (since, wait) in [(0, 200), (150, 50), (1000, 0)] {
        for between in [false, true] {
            talk_start(&view, "a", cx);
            talk_said(&view, "one", cx);
            talk_later(since, cx);
            cx.simulate_keystrokes("enter");
            talk_enter_up(cx);
            assert_eq!(talk_sent(&view, "a", cx), ["one "], "{since}");
            talk_ends(&view, Update::Text("one".into()), cx);
            if wait > 0 {
                talk_later(wait - 1, cx);
                assert!(talk_sent(&view, "a", cx).is_empty(), "{since}: too early");
                if between {
                    cx.simulate_keystrokes("x");
                }
                talk_later(1, cx);
                assert_eq!(talk_sent(&view, "a", cx), [if between { "x" } else { "\r" }], "{since}");
            } else {
                assert_eq!(talk_sent(&view, "a", cx), ["\r"], "{since}");
            }
        }
    }

    // The terminal is gone as a phrase comes: the recording stops, and the rest stays.
    talk_start(&view, "a", cx);
    talk_said(&view, "one", cx);
    view.update(cx, |this, cx| this.terms["a"].view.update(cx, |t, _| t.lost = true));
    talk_said(&view, "one two", cx);
    assert_eq!(phase(), Phase::Finishing);
    talk_ends(&view, Update::Text("one two three".into()), cx);
    assert_eq!((talk_sent(&view, "a", cx), talk_strip(&view, cx).as_deref()), (vec!["one ".to_owned()], Some("kept:two three")));
}

#[test]
fn voice_waits_while_the_person_types_in_that_terminal() {
    in_own_process_with_a_silent_voice("voice_by_hand");
}

#[gpui::test]
fn voice_by_hand(cx: &mut gpui::TestAppContext) {
    use crate::voice::Update;
    if !running_alone("voice_by_hand") { return; }
    let (view, cx) = open_talk_terminals(cx);
    // A space goes first where what was typed did not end in one.
    for (keys, gap) in [("x", " "), ("space", ""), ("enter", ""), ("x space", "")] {
        talk_start(&view, "a", cx);
        talk_said(&view, "one", cx);
        // Enter is voice's while it records, so that one is typed in the input method's way.
        if keys == "enter" {
            cx.update(|window, cx| {
                let term = view.read(cx).terms["a"].view.clone();
                term.update(cx, |t, cx| gpui::EntityInputHandler::replace_text_in_range(t, None, "\r", window, cx));
            });
        } else {
            cx.simulate_keystrokes(keys);
        }
        talk_sent(&view, "a", cx);
        talk_said(&view, "one two", cx);
        talk_said(&view, "one two three", cx);
        assert!(talk_sent(&view, "a", cx).is_empty(), "{keys}: nothing lands inside what is written");
        talk_ends(&view, Update::Text("one two three".into()), cx);
        assert_eq!(talk_sent(&view, "a", cx), [format!("{gap}two three ")], "{keys}");
    }
    // Typing elsewhere changes nothing, and the next recording starts afresh.
    talk_start(&view, "a", cx);
    cx.update(|window, cx| view.read(cx).terms["b"].focus.clone().focus(window, cx));
    cx.simulate_keystrokes("x");
    talk_said(&view, "one", cx);
    assert_eq!(talk_sent(&view, "a", cx), ["one "]);
    // Enter by hand after typing: the rest, and Enter.
    talk_focus(&view, "a", cx);
    cx.simulate_keystrokes("x");
    cx.simulate_keystrokes("enter");
    talk_enter_up(cx);
    talk_sent(&view, "a", cx);
    talk_ends(&view, Update::Text("one".into()), cx);
    talk_later(500, cx);
    assert_eq!(talk_sent(&view, "a", cx), ["\r"]);
}

#[test]
fn a_shortcut_tapped_again_with_cmd_still_down_is_a_new_press() {
    in_own_process_with_a_silent_voice("voice_cmd_again");
}

#[gpui::test]
fn voice_cmd_again(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, phase};
    if !running_alone("voice_cmd_again") { return; }
    let (view, cx) = open_talk_terminals(cx);
    cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.voice.shortcut = "cmd-f8".into(), window, cx)));
    cx.run_until_parked();
    let press = |is_held: bool, cx: &mut gpui::VisualTestContext| {
        cx.simulate_event(gpui::KeyDownEvent { keystroke: gpui::Keystroke::parse("cmd-f8").unwrap(), is_held, prefer_character_input: false });
    };
    press(false, cx);
    for _ in 0..5 {
        press(true, cx);
    }
    assert_eq!(phase(), Phase::Listening, "repeats");
    // No key-up came.
    press(false, cx);
    let told = cfg!(not(any(target_os = "linux", target_os = "freebsd")));
    assert_eq!(phase(), if told { Phase::Finishing } else { Phase::Listening });
    press(true, cx);
    assert_eq!(phase(), if told { Phase::Finishing } else { Phase::Listening });
    crate::voice::cancel();
}

#[test]
fn each_voice_mode_ends_a_recording_its_own_way_from_the_real_keys() {
    for mode in ["toggle", "hold", "auto"] {
        in_own_process_with_a_silent_voice(&format!("voice_mode_{mode}"));
    }
}

#[gpui::test]
fn voice_mode_toggle(cx: &mut gpui::TestAppContext) {
    if running_alone("voice_mode_toggle") {
        voice_mode_keys(crate::voice::shortcut::Mode::Toggle, cx);
    }
}

#[gpui::test]
fn voice_mode_hold(cx: &mut gpui::TestAppContext) {
    if running_alone("voice_mode_hold") {
        voice_mode_keys(crate::voice::shortcut::Mode::Hold, cx);
    }
}

#[gpui::test]
fn voice_mode_auto(cx: &mut gpui::TestAppContext) {
    if running_alone("voice_mode_auto") {
        voice_mode_keys(crate::voice::shortcut::Mode::Auto, cx);
    }
}

fn voice_mode_keys(mode: crate::voice::shortcut::Mode, cx: &mut gpui::TestAppContext) {
    use crate::voice::shortcut::Mode;
    use crate::voice::{DEFAULT_SHORTCUT, Phase, phase};
    let (view, cx) = open_talk_terminals(cx);
    let set = |mode: Mode, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.voice.mode = mode, window, cx)));
        cx.run_until_parked();
    };
    let hint = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |this, _| this.voice_hint()).unwrap();
    for long in [false, true] {
        // Let go by the key, or first by a modifier.
        for by_key in [true, false] {
            let why = format!("long: {long}, by the key: {by_key}");
            set(mode, cx);
            talk_focus(&view, "a", cx);
            cx.simulate_keystrokes(DEFAULT_SHORTCUT);
            assert_eq!(phase(), Phase::Listening, "{why}: it starts on the press");
            assert_eq!(hint(cx).contains("Let go"), mode != Mode::Toggle, "{why}: {}", hint(cx));
            // Changed meanwhile: it ends as it began.
            set(if mode == Mode::Hold { Mode::Toggle } else { Mode::Hold }, cx);
            talk_held(&view, long, cx);
            if by_key {
                talk_key_up("m", cx);
            } else {
                cx.simulate_modifiers_change(gpui::Modifiers { shift: true, ..Default::default() });
                talk_key_up("m", cx);
            }
            let ended = mode == Mode::Hold || (mode == Mode::Auto && long);
            assert_eq!(phase(), if ended { Phase::Finishing } else { Phase::Listening }, "{why}");
            assert!(view.read_with(cx, |this, _| this.talk.held.is_none()), "{why}");
            crate::voice::cancel();
            talk_tick(cx);
        }
    }
    // Asked for while finishing: hold wants it only while the key stays down.
    set(mode, cx);
    talk_start(&view, "a", cx);
    talk_run(&view, "voice.toggle", false, cx);
    cx.simulate_keystrokes(DEFAULT_SHORTCUT);
    assert!(hint(cx).starts_with("Then listening again"), "{}", hint(cx));
    talk_key_up("m", cx);
    assert_eq!(hint(cx).starts_with("Then listening again"), mode != Mode::Hold, "{}", hint(cx));
    crate::voice::cancel();
}

#[test]
fn a_press_while_finishing_starts_the_next_recording_after_the_words() {
    in_own_process_with_a_silent_voice("voice_again");
}

#[gpui::test]
fn voice_again(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, Update, phase};
    if !running_alone("voice_again") { return; }
    let (view, cx) = open_talk_terminals(cx);
    // Stopped, with `b` having the keyboard at the press that asks for the next.
    let asked = |cx: &mut gpui::VisualTestContext| {
        talk_start(&view, "a", cx);
        talk_run(&view, "voice.toggle", false, cx);
        talk_focus(&view, "b", cx);
        assert!(talk_run(&view, "voice.toggle", false, cx).get("error").is_none());
        assert_eq!(phase(), Phase::Finishing);
        talk_sent(&view, "a", cx);
        talk_toasts(&view, cx);
    };
    // The last words, as the recorder gives them: it is idle by then.
    let words_come = |cx: &mut gpui::VisualTestContext| {
        crate::voice::cancel();
        talk_feed(&view, Update::Text("last words".into()), cx);
    };

    asked(cx);
    words_come(cx);
    assert_eq!(talk_sent(&view, "a", cx), ["last words "]);
    assert_eq!((phase(), talk_strip(&view, cx).as_deref()), (Phase::Listening, Some("there/b")));
    assert_eq!(talk_toasts(&view, cx), 0);

    // Once more, or Esc, takes it back: the last words still come.
    for back in ["again", "escape"] {
        asked(cx);
        if back == "again" {
            talk_run(&view, "voice.toggle", false, cx);
        } else {
            cx.simulate_keystrokes("escape");
        }
        assert_eq!((phase(), talk_strip(&view, cx).as_deref()), (Phase::Finishing, Some("there/a")), "{back}");
        words_come(cx);
        assert_eq!((phase(), talk_strip(&view, cx), talk_sent(&view, "a", cx)), (Phase::Idle, None, vec!["last words ".to_owned()]), "{back}");
    }

    // The window left meanwhile: nothing starts, and nothing is said of it.
    asked(cx);
    cx.deactivate_window();
    words_come(cx);
    assert_eq!((phase(), talk_strip(&view, cx), talk_toasts(&view, cx)), (Phase::Idle, None, 0));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();

    // The next one's terminal gone: the reason once.
    asked(cx);
    view.update(cx, |this, cx| this.terms["b"].view.update(cx, |t, _| t.ended = Some("exited".into())));
    words_come(cx);
    assert_eq!((phase(), talk_strip(&view, cx), talk_toasts(&view, cx)), (Phase::Idle, None, 1));
    view.update(cx, |this, cx| this.terms["b"].view.update(cx, |t, _| t.ended = None));

    // Words that could not be typed are not written over.
    asked(cx);
    view.update(cx, |this, cx| this.terms["a"].view.update(cx, |t, _| t.lost = true));
    words_come(cx);
    assert_eq!((phase(), talk_strip(&view, cx).as_deref(), talk_toasts(&view, cx)), (Phase::Idle, Some("kept:last words"), 1));

    // Without a terminal to be for, the press says why.
    talk_start(&view, "a", cx);
    talk_run(&view, "voice.toggle", false, cx);
    cx.update(|window, cx| view.update(cx, |this, cx| this.focus.focus(window, cx)));
    let reply = talk_run(&view, "voice.toggle", false, cx);
    assert!(reply["error"].as_str().is_some_and(|why| why.contains("Click into a terminal")), "{reply}");
    crate::voice::cancel();
}

#[test]
fn the_voice_pills_hint_says_what_the_keys_do_now() {
    in_own_process_with_a_silent_voice("voice_hints");
}

#[gpui::test]
fn voice_hints(cx: &mut gpui::TestAppContext) {
    use crate::voice::{DEFAULT_SHORTCUT, Update};
    if !running_alone("voice_hints") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let hint = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |this, _| this.voice_hint());
    let words = || Update::Partial { committed: "some".into(), tentative: "words".into() };
    assert_eq!(hint(cx), None);
    talk_start(&view, "a", cx);
    assert_eq!(hint(cx).unwrap(), "Enter sends · Esc cancels");
    talk_feed(&view, words(), cx);
    assert_eq!(hint(cx).unwrap(), "", "the usual keys leave once there are words");
    talk_run(&view, "voice.toggle", false, cx);
    assert_eq!(hint(cx).unwrap(), "Finishing... · Enter sends · Esc cancels");
    cx.simulate_keystrokes("enter");
    assert_eq!(hint(cx).unwrap(), "Sending... · Esc cancels");
    talk_enter_up(cx);
    cx.simulate_keystrokes("escape");
    assert_eq!(hint(cx), None);

    // The shortcut is down.
    talk_focus(&view, "a", cx);
    cx.simulate_keystrokes(DEFAULT_SHORTCUT);
    assert_eq!(hint(cx).unwrap(), "Let go to finish · Enter sends");
    cx.simulate_keystrokes("enter");
    assert_eq!(hint(cx).unwrap(), "Sending...");
    talk_enter_up(cx);
    talk_key_up("m", cx);
    // Nothing is left of it in the next one.
    talk_start(&view, "a", cx);
    assert_eq!(hint(cx).unwrap(), "Enter sends · Esc cancels");
    talk_feed(&view, Update::Asking, cx);
    assert_eq!(hint(cx).unwrap(), "Esc cancels", "Enter does nothing yet");
    crate::voice::cancel();
    talk_tick(cx);

    // The other terminal has the keyboard: Enter is its own, tapped or held.
    talk_start(&view, "a", cx);
    talk_focus(&view, "b", cx);
    talk_tick(cx);
    assert_eq!(hint(cx).unwrap(), "Esc cancels");
    crate::voice::cancel();
    talk_tick(cx);
    talk_focus(&view, "a", cx);
    cx.simulate_keystrokes(DEFAULT_SHORTCUT);
    talk_focus(&view, "b", cx);
    talk_tick(cx);
    assert_eq!(hint(cx).unwrap(), "Let go to finish");
    crate::voice::cancel();
}

#[test]
fn a_voice_pill_that_leaves_before_it_is_there_fades_from_where_it_was() {
    in_own_process_with_a_silent_voice("voice_pill_leaves_early");
}

#[gpui::test]
fn voice_pill_leaves_early(cx: &mut gpui::TestAppContext) {
    if !running_alone("voice_pill_leaves_early") { return; }
    let (view, cx) = open_talk_terminals(cx);
    for after in [0, 20, 60, 120, 170] {
        talk_start(&view, "a", cx);
        talk_pill(cx);
        for _ in 0..after / 10 {
            talk_later(10, cx);
            talk_pill(cx);
        }
        let (was, opaque) = talk_pill(cx).unwrap();
        assert!(opaque < 1.0, "after {after} ms it is not there yet");
        cx.simulate_keystrokes("escape");
        let (mut at, mut faint) = talk_pill(cx).expect("it does not just vanish");
        assert!((faint - opaque).abs() < 0.01 && (at.origin.y - was.origin.y).abs() <= 1.0, "after {after} ms: {opaque} to {faint}, {was:?} to {at:?}");
        for step in 1..=14 {
            talk_later(10, cx);
            match talk_pill(cx) {
                Some((now, less)) => {
                    assert!(step < 14 && less < faint, "after {after} ms, {} ms on: {faint} to {less}", step * 10);
                    assert!(now.origin.y <= at.origin.y && now.origin.x == at.origin.x && now.size == at.size, "{at:?} to {now:?}");
                    (at, faint) = (now, less);
                }
                None => assert_eq!(step, 14, "after {after} ms: gone in {}", step * 10),
            }
        }
    }
}

#[test]
fn the_voice_pill_says_when_it_is_getting_ready_and_dots_what_has_no_words_yet() {
    in_own_process_with_a_silent_voice("voice_waiting");
}

#[gpui::test]
fn voice_waiting(cx: &mut gpui::TestAppContext) {
    use crate::voice::Update;
    if !running_alone("voice_waiting") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let shows = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |this, _| this.voice_status().unwrap());
    let later = |ms, cx: &mut gpui::VisualTestContext| {
        cx.executor().advance_clock(std::time::Duration::from_millis(ms));
        cx.run_until_parked();
    };
    talk_start(&view, "a", cx);
    later(400, cx);
    assert_eq!(shows(cx), ("Listening", false), "not yet remarked on");
    later(200, cx);
    assert_eq!(shows(cx), ("Starting the microphone", false), "no sound yet");
    talk_feed(&view, Update::Level(0.5), cx);
    later(100, cx);
    assert_eq!(shows(cx), ("Getting ready, keep talking", true));
    talk_feed(&view, Update::Ready, cx);
    later(100, cx);
    assert_eq!(shows(cx).0, "Getting ready, keep talking", "not for a flash");
    later(500, cx);
    assert_eq!(shows(cx), ("Listening", true));
    talk_feed(&view, Update::Partial { committed: "one".into(), tentative: String::new() }, cx);
    talk_feed(&view, Update::Level(0.01), cx);
    assert!(!shows(cx).1, "silence after the words");
    talk_run(&view, "voice.toggle", false, cx);
    assert_eq!(shows(cx), ("Finishing", true));
    crate::voice::cancel();
}

#[test]
fn the_voice_pills_dots_end_when_a_sound_brings_no_words() {
    in_own_process_with_a_silent_voice("voice_cough");
}

#[gpui::test]
fn voice_cough(cx: &mut gpui::TestAppContext) {
    use crate::voice::Update;
    if !running_alone("voice_cough") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let dots = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |this, _| this.voice_status().unwrap().1);
    let later = |ms, cx: &mut gpui::VisualTestContext| {
        cx.executor().advance_clock(std::time::Duration::from_millis(ms));
        cx.run_until_parked();
    };
    talk_start(&view, "a", cx);
    talk_feed(&view, Update::Level(0.5), cx);
    later(2500, cx);
    talk_feed(&view, Update::Level(0.01), cx);
    assert!(dots(cx), "the words may still come");
    later(600, cx);
    assert!(!dots(cx), "no words for 3 s");
    talk_feed(&view, Update::Level(0.5), cx);
    later(3500, cx);
    talk_run(&view, "voice.toggle", false, cx);
    assert!(dots(cx), "finishing");
    crate::voice::cancel();
}

#[test]
fn getting_ready_starts_afresh_with_each_voice_recording() {
    in_own_process_with_a_silent_voice("voice_afresh");
}

#[gpui::test]
fn voice_afresh(cx: &mut gpui::TestAppContext) {
    use crate::voice::Update;
    if !running_alone("voice_afresh") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let shows = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |this, _| this.voice_status().unwrap());
    let getting_ready = "Getting ready, keep talking";
    // It ends while getting ready, and once it was ready: neither is seen of it in the next.
    for ready in [false, true, false] {
        talk_start(&view, "a", cx);
        assert_eq!(shows(cx), ("Listening", false));
        talk_later(700, cx);
        assert_eq!(shows(cx), ("Starting the microphone", false), "no level yet");
        talk_feed(&view, Update::Level(0.01), cx);
        talk_later(40, cx);
        assert_eq!(shows(cx), (getting_ready, false), "a quiet level will do");
        talk_feed(&view, Update::Level(0.5), cx);
        if ready {
            talk_feed(&view, Update::Ready, cx);
            talk_later(400, cx);
            assert_eq!(shows(cx), (getting_ready, true), "for half a second");
            talk_later(150, cx);
            assert_eq!(shows(cx), ("Listening", true));
        } else {
            talk_later(5000, cx);
            assert_eq!(shows(cx).0, getting_ready, "as long as it takes");
            talk_feed(&view, Update::Level(0.5), cx);
        }
        cx.simulate_keystrokes("escape");
    }
    // Not before half a second, and not at all if the model is there by then. An older
    // helper shows that with its first words only.
    for update in [Update::Ready, Update::Partial { committed: String::new(), tentative: "one".into() }] {
        talk_start(&view, "a", cx);
        talk_feed(&view, Update::Level(0.5), cx);
        talk_later(450, cx);
        assert_eq!(shows(cx).0, "Listening", "{update:?}");
        talk_feed(&view, update, cx);
        for _ in 0..4 {
            talk_later(300, cx);
            assert_eq!(shows(cx).0, "Listening");
        }
    }
    crate::voice::cancel();
}

#[test]
fn the_voice_pills_dots_follow_sound_without_words_and_show_with_reduced_motion() {
    in_own_process_with_a_silent_voice("voice_dots");
}

#[gpui::test]
fn voice_dots(cx: &mut gpui::TestAppContext) {
    use crate::voice::Update;
    if !running_alone("voice_dots") { return; }
    let (view, cx) = open_talk_terminals(cx);
    // As said, and as drawn: three of 3 pixels.
    let dots = |cx: &mut gpui::VisualTestContext| {
        let said = view.read_with(cx, |this, _| this.voice_status().unwrap().1);
        let zoom = crate::settings::get().zoom;
        let small = |v: gpui::Pixels| (f32::from(v) / zoom - 3.0).abs() < 0.5;
        let drawn = talk_boxes(cx).iter().filter(|b| small(b.size.width) && small(b.size.height)).count();
        assert_eq!(drawn, if said { 3 } else { 0 });
        said
    };
    let words = |text: &str| Update::Partial { committed: String::new(), tentative: text.into() };
    for reduced in [false, true] {
        cx.update(|_, cx| cx.set_reduce_motion(reduced));
        talk_start(&view, "a", cx);
        talk_settles(cx);
        for quiet in [0.0, 0.08, -1.0, f32::NAN] {
            talk_feed(&view, Update::Level(quiet), cx);
            assert!(!dots(cx), "{quiet}");
        }
        talk_feed(&view, Update::Level(0.081), cx);
        assert!(dots(cx));
        // Each sound counts from its own time, a quiet level does not.
        talk_later(2900, cx);
        talk_feed(&view, Update::Level(0.5), cx);
        talk_later(2900, cx);
        talk_feed(&view, Update::Level(0.0), cx);
        assert!(dots(cx), "3 s from the last sound");
        talk_later(150, cx);
        assert!(!dots(cx), "no longer than 3 s");
        // Words end them, the same words again do not.
        talk_feed(&view, Update::Level(0.5), cx);
        talk_feed(&view, words("one"), cx);
        assert!(!dots(cx));
        talk_feed(&view, Update::Level(0.5), cx);
        talk_feed(&view, words("one"), cx);
        assert!(dots(cx), "nothing new");
        talk_feed(&view, words("one two"), cx);
        assert!(!dots(cx));
        // While the text is coming, however long that takes.
        talk_run(&view, "voice.toggle", false, cx);
        talk_later(10_000, cx);
        assert!(dots(cx), "finishing");
        crate::voice::cancel();
        talk_tick(cx);
        // Not while the system asks.
        talk_start(&view, "a", cx);
        talk_feed(&view, Update::Level(0.5), cx);
        talk_feed(&view, Update::Asking, cx);
        assert!(!dots(cx), "asking");
    }
    // Not for kept text.
    talk_start(&view, "a", cx);
    talk_feed(&view, Update::Level(0.5), cx);
    view.update(cx, |this, cx| this.terms["a"].view.update(cx, |t, _| t.lost = true));
    talk_ends(&view, Update::Text("kept".into()), cx);
    assert_eq!(talk_strip(&view, cx).as_deref(), Some("kept:kept"));
    talk_settles(cx);
    let zoom = crate::settings::get().zoom;
    assert!(talk_boxes(cx).iter().all(|b| (f32::from(b.size.width) / zoom - 3.0).abs() > 0.5 || (f32::from(b.size.height) / zoom - 3.0).abs() > 0.5));
}

#[test]
fn an_enter_whose_key_up_never_comes_does_not_swallow_the_next_one() {
    in_own_process_with_a_silent_voice("voice_enter_lost_up");
}

#[gpui::test]
fn voice_enter_lost_up(cx: &mut gpui::TestAppContext) {
    use crate::voice::Update;
    if !running_alone("voice_enter_lost_up") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let sent = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |this, cx| this.terms["a"].view.read(cx).sent.borrow().len());
    let cmd = gpui::Modifiers { platform: true, shift: true, ..Default::default() };
    let deliver = |cx: &mut gpui::VisualTestContext| {
        talk_feed(&view, Update::Text("hello".into()), cx);
        cx.executor().advance_clock(std::time::Duration::from_millis(250));
        cx.run_until_parked();
    };

    // Enter is let go while Cmd is down: macOS says nothing of it. X11 always does.
    let lost_up = |cx: &mut gpui::VisualTestContext| {
        if cfg!(any(target_os = "linux", target_os = "freebsd")) {
            talk_enter_up(cx);
        }
    };
    talk_start(&view, "a", cx);
    cx.simulate_keystrokes("enter");
    cx.simulate_modifiers_change(cmd);
    talk_enter_repeat(cx);
    deliver(cx);
    talk_enter_repeat(cx);
    assert_eq!(sent(cx), 2, "its repeats are still voice's");
    lost_up(cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(sent(cx), 3, "a new one is the terminal's, also with Cmd still down");

    // The next recording's first Enter.
    talk_start(&view, "a", cx);
    cx.simulate_keystrokes("enter");
    crate::voice::cancel();
    talk_tick(cx);
    lost_up(cx);
    talk_start(&view, "a", cx);
    cx.simulate_keystrokes("enter");
    deliver(cx);
    assert_eq!(sent(cx), 5, "pasted and sent");
    crate::voice::cancel();
}

#[test]
fn the_voice_bar_is_as_see_through_as_its_words_allow_in_every_shipped_theme() {
    in_own_process("voice_bar_contrast");
}

#[gpui::test]
fn voice_bar_contrast(cx: &mut gpui::TestAppContext) {
    use super::voice_strip::{DIM, bar_alpha, contrast};
    use crate::settings::{PRESETS, Settings, color};
    use gpui::{black, white};
    if !running_alone("voice_bar_contrast") { return; }
    // The rule itself: never under 0.90, more where letters behind would swallow the words, opaque at worst.
    assert!((contrast(black(), white()) - 21.0).abs() < 0.01);
    assert_eq!(bar_alpha(black(), white(), [black(), black()]), 0.9);
    let more = bar_alpha(gpui::hsla(0.0, 0.0, 0.43, 1.0), white(), [black(), white()]);
    assert!(more > 0.9 && more < 1.0, "{more}");
    assert!(contrast(white(), white().blend(gpui::hsla(0.0, 0.0, 0.43, more))) >= 4.5);
    assert!(contrast(white(), white().blend(gpui::hsla(0.0, 0.0, 0.43, more - 0.01))) < 4.5);
    assert_eq!(bar_alpha(white(), white(), [black(), white()]), 1.0);

    let (_view, _cx) = open_window(cx, "unused", "", serde_json::json!({"id": "root", "type": "block", "content": {"terminal": "there/a"}}));
    let shipped = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/defaults/themes")).unwrap().map(|e| e.unwrap().path().file_stem().unwrap().to_string_lossy().into_owned());
    let names: Vec<String> = PRESETS.iter().map(|n| n.to_string()).chain(shipped).collect();
    assert!(names.len() > 10, "{names:?}");
    for name in names {
        crate::settings::set(Settings { theme: name.clone(), ..Default::default() });
        let surface = if color("popover").l > 0.5 { color("popover") } else { color("popover").blend(color("foreground").opacity(0.1)) };
        let (ink, behind) = (color("foreground"), [color("background"), color("terminal_foreground")]);
        let alpha = bar_alpha(surface, ink, behind);
        assert_eq!(alpha, 0.9, "{name}");
        let dim = surface.blend(ink.opacity(DIM));
        assert!(contrast(dim, surface) >= 4.5, "{name}: quiet text on the bar itself");
        for (under, least) in behind.into_iter().zip([4.5, 3.0]) {
            let fill = under.blend(surface.opacity(alpha));
            let (words, quiet) = (contrast(ink, fill), contrast(dim, fill));
            println!("{name}: words {words:.2}, quiet {quiet:.2}");
            assert!(words >= 4.5 && quiet >= least, "{name}: words {words:.2}, quiet {quiet:.2}");
        }
    }
}

/// The bar as it stands now.
fn talk_bar(cx: &mut gpui::VisualTestContext) -> gpui::Bounds<f32> {
    talk_settles(cx);
    talk_pill(cx).expect("the bar is there").0
}

/// The left button goes down at `from` and is held on to `to`.
fn talk_drag(from: (f32, f32), to: (f32, f32), cx: &mut gpui::VisualTestContext) {
    use gpui::{Modifiers, MouseButton, point, px};
    cx.simulate_mouse_down(point(px(from.0), px(from.1)), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_mouse_move(point(px(to.0), px(to.1)), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
}

fn talk_drop(at: (f32, f32), cx: &mut gpui::VisualTestContext) {
    cx.simulate_mouse_up(gpui::point(gpui::px(at.0), gpui::px(at.1)), gpui::MouseButton::Left, gpui::Modifiers::default());
    cx.run_until_parked();
}

#[test]
fn the_voice_bar_is_dragged_by_its_body_and_nothing_else_happens() {
    in_own_process_with_a_silent_voice("voice_bar_drag");
}

#[gpui::test]
fn voice_bar_drag(cx: &mut gpui::TestAppContext) {
    use super::movable::voice_place;
    use crate::voice::{Phase, Update, phase};
    if !running_alone("voice_bar_drag") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let focused = |slot: &str, cx: &mut gpui::VisualTestContext| cx.update(|window, cx| view.read(cx).terms[slot].focus.is_focused(window));
    let held = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |this, _| this.win_drag.is_some());
    talk_start(&view, "a", cx);
    talk_focus(&view, "b", cx);
    let home = talk_bar(cx);
    let at = (home.origin.x + 8.0, home.origin.y + 10.0);

    // A press, and one that moves less than 4 px, leave it and save nothing.
    for to in [at, (at.0 + 3.0, at.1 - 3.0)] {
        talk_drag(at, to, cx);
        assert_eq!(talk_bar(cx), home, "{to:?}");
        talk_drop(to, cx);
        assert_eq!((talk_bar(cx), voice_place(), held(cx)), (home, None, false));
        assert!(focused("b", cx), "the press is not the terminal's");
    }

    // From 4 px on it follows, held where it was taken, and saves only when let go.
    for (dx, dy) in [(4.0, 0.0), (-50.0, -300.0), (637.0, -500.0)] {
        talk_drag(at, (at.0 + dx, at.1 + dy), cx);
        let now = talk_bar(cx);
        assert!(talk_same_place(now, gpui::bounds(gpui::point(home.origin.x + dx, home.origin.y + dy), home.size)), "{now:?} for {dx}, {dy}");
        assert_eq!(voice_place(), None);
        talk_drop((at.0 + dx, at.1 + dy), cx);
        let place = voice_place().expect("saved");
        assert!((place.x - (home.origin.x + dx) / (1200.0 - 460.0)).abs() < 0.005 && (place.y - (home.origin.y + dy) / (900.0 - 52.0)).abs() < 0.005, "{place:?}");
        assert!(talk_same_place(talk_bar(cx), now) && !held(cx));
        super::movable::remember_voice(None);
        view.update(cx, |this, cx| {
            this.talk.place = None;
            cx.notify();
        });
    }
    assert!(focused("b", cx));

    // Beyond the window it stops at the edge.
    talk_drag(at, (-500.0, 5000.0), cx);
    let now = talk_bar(cx);
    assert_eq!((now.origin.x, now.origin.y + now.size.height), (0.0, 900.0));
    talk_drop((-500.0, 5000.0), cx);
    assert_eq!(voice_place(), Some(gpui::point(0.0, 1.0)));

    // Keys work while it is held, and the words arriving end the drag where it is.
    let at = (8.0, 860.0);
    talk_focus(&view, "a", cx);
    talk_drag(at, (300.0, 400.0), cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(phase(), Phase::Finishing);
    talk_enter_up(cx);
    let dragged = talk_bar(cx);
    talk_feed(&view, Update::Text("said".into()), cx);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(!held(cx), "nothing stays grabbed");
    assert!(talk_typed(&view, "a", cx));
    let (fading, _) = talk_pill(cx).expect("it fades where it was dragged to");
    assert!(talk_same_place(fading, dragged), "{fading:?}, not {dragged:?}");
    cx.simulate_mouse_move(gpui::point(gpui::px(900.0), gpui::px(100.0)), gpui::MouseButton::Left, gpui::Modifiers::default());
    talk_drop((900.0, 100.0), cx);
    crate::voice::cancel();
    talk_tick(cx);

    // Esc while it is held.
    talk_start(&view, "a", cx);
    let bar = talk_bar(cx);
    let at = (bar.origin.x + 8.0, bar.origin.y + 10.0);
    talk_drag(at, (at.0 + 50.0, at.1), cx);
    cx.simulate_keystrokes("escape");
    assert_eq!(phase(), Phase::Idle);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(!held(cx));
    talk_drop(at, cx);
}

#[test]
fn the_voice_bars_place_holds_at_any_size_until_a_double_click_forgets_it() {
    in_own_process_with_a_silent_voice("voice_bar_place");
}

#[gpui::test]
fn voice_bar_place(cx: &mut gpui::TestAppContext) {
    use super::movable::voice_place;
    use gpui::{Modifiers, MouseButton, point, px, size};
    if !running_alone("voice_bar_place") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let file = crate::mods::app_dir().join("windows.json");
    talk_start(&view, "a", cx);
    let home = talk_bar(cx);

    // Missing, broken or out of range: the usual place.
    for text in ["", "{", "[]", "{}", r#"{"voice": null}"#, r#"{"voice": [0.5]}"#, r#"{"voice": [0.5, 0.5, 0.5]}"#, r#"{"voice": ["0", "0"]}"#, r#"{"voice": [-0.1, 0]}"#, r#"{"voice": [0, 1.01]}"#, r#"{"voice": [1e99, 0]}"#] {
        std::fs::write(&file, text).unwrap();
        assert_eq!(voice_place(), None, "{text}");
        talk_start(&view, "a", cx);
        assert_eq!(talk_bar(cx), home, "{text}");
    }

    std::fs::write(&file, r#"{"voice": [1, 0.25]}"#).unwrap();
    talk_start(&view, "a", cx);
    for (width, height, zoom) in [(1200.0, 900.0, 1.0), (700.0, 500.0, 1.0), (1600.0, 1000.0, 2.0), (1200.0, 900.0, 0.5), (400.0, 300.0, 1.0), (60.0, 40.0, 1.0)] {
        cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.zoom = zoom, window, cx)));
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
        talk_settles(cx);
        let Some((bar, _)) = talk_pill(cx) else {
            assert!(width < 100.0, "no bar at {width} x {height}");
            continue;
        };
        let free = (width - bar.size.width, height - bar.size.height);
        assert!((bar.origin.x - free.0.max(0.0)).abs() <= 1.0 && (bar.origin.y - free.1.max(0.0) * 0.25).abs() <= 1.0, "{bar:?} in {width} x {height} at {zoom}");
    }
    cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.zoom = 1.0, window, cx)));
    cx.simulate_resize(size(px(1200.0), px(900.0)));
    cx.run_until_parked();

    // Reduced motion: at its place in the first frame.
    cx.update(|_, cx| cx.set_reduce_motion(true));
    talk_start(&view, "b", cx);
    let (bar, opaque) = talk_pill(cx).unwrap();
    assert_eq!((bar.origin.x, bar.origin.y, opaque), (740.0, 212.0, 1.0));

    // A double-click on it forgets the place.
    let at = point(px(bar.origin.x + 8.0), px(bar.origin.y + 10.0));
    cx.simulate_event(gpui::MouseDownEvent { position: at, modifiers: Modifiers::default(), button: MouseButton::Left, click_count: 2, first_mouse: false });
    cx.run_until_parked();
    assert_eq!(voice_place(), None);
    assert!(view.read_with(cx, |this, _| this.win_drag.is_none()));
    let pane = talk_pane(&view, "b", cx);
    let (bar, _) = talk_pill(cx).unwrap();
    assert!(talk_same_place(bar, talk_pill_place(Some(pane), cx)), "{bar:?}");
    crate::voice::cancel();
}

/// These came with one look at the recorder: nothing is drawn or run between them.
fn talk_at_once(view: &gpui::Entity<super::AppWindow>, updates: Vec<crate::voice::Update>, cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| view.update(cx, |this, cx| updates.into_iter().for_each(|update| this.voice_update(update, window, cx))));
    cx.run_until_parked();
}

/// `text` reaches `slot`'s terminal as an input method or the clipboard brings it.
fn talk_by_hand(view: &gpui::Entity<super::AppWindow>, slot: &str, text: &str, pasted: bool, cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| {
        let term = view.read(cx).terms[slot].view.clone();
        term.update(cx, |t, cx| if pasted {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.into()));
            t.paste(cx);
        } else {
            gpui::EntityInputHandler::replace_text_in_range(t, None, text, window, cx);
        });
    });
    cx.run_until_parked();
}

#[test]
fn however_a_voice_recording_goes_each_word_is_typed_once_and_in_order() {
    in_own_process_with_a_silent_voice("voice_each_word_once");
}

#[gpui::test]
fn voice_each_word_once(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, Update, phase};
    if !running_alone("voice_each_word_once") { return; }
    let (view, cx) = open_talk_terminals(cx);
    // Always the same numbers: a failure names its round.
    let mut seed = 7u32;
    let mut roll = |sides: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) % sides
    };
    // How the rounds ended, so that none of the ways is left out unseen.
    let mut ways = std::collections::BTreeMap::new();
    for round in 0..120 {
        talk_start(&view, "a", cx);
        assert!(talk_sent(&view, "a", cx).is_empty(), "round {round}: something followed the last recording");
        // `said`: the words so far; `typed`: how many of them the terminal must have by now.
        let (mut committed, mut said, mut typed, mut hand) = (String::new(), Vec::new(), 0, false);
        let mut got: Vec<String> = Vec::new();
        for _ in 0..roll(8) {
            match roll(4) {
                0 if !hand && roll(3) == 0 => {
                    cx.simulate_keystrokes("x");
                    assert_eq!(talk_sent(&view, "a", cx), ["x"], "round {round}");
                    hand = true;
                }
                0 => talk_later(u64::from(roll(300)), cx),
                _ => {
                    // None, one or several phrases more, with borders of one to four bytes.
                    let mut updates = Vec::new();
                    for _ in 0..roll(3) {
                        let word = format!("{}{}", said.len(), ["a", "é", "に", "👩", "e\u{301}"][roll(5) as usize]);
                        if !committed.is_empty() {
                            committed.push_str([" ", "\n", "\u{2028}", "  "][roll(4) as usize]);
                        }
                        committed.push_str(&word);
                        said.push(word);
                        updates.push(Update::Partial { committed: committed.clone(), tentative: String::new() });
                    }
                    updates.push(Update::Partial { committed: committed.clone(), tentative: "never".into() });
                    talk_at_once(&view, updates, cx);
                    let new = talk_sent(&view, "a", cx);
                    assert!(!hand || new.is_empty(), "round {round}: {new:?} inside what is written");
                    got.extend(new);
                    if !hand {
                        typed = said.len();
                    }
                    let words: Vec<_> = got.iter().flat_map(|s| s.split_whitespace()).collect();
                    assert_eq!(words, said[..typed], "round {round}: typed at the pause");
                }
            }
        }
        let (enter, stop) = (roll(2) == 0, roll(2) == 0);
        if stop {
            talk_run(&view, "voice.toggle", false, cx);
        }
        if enter {
            cx.simulate_keystrokes("enter");
            talk_enter_up(cx);
        }
        assert_eq!(phase(), if enter || stop { Phase::Finishing } else { Phase::Listening }, "round {round}");
        assert!(talk_sent(&view, "a", cx).is_empty(), "round {round}: Enter is voice's");
        let more = if roll(2) == 0 { " last" } else { "" };
        let all = format!("{committed}{more}");
        let way = ["text", "failed", "escape"][roll(3) as usize];
        match way {
            "text" => talk_ends(&view, Update::Text(all.clone()), cx),
            "failed" => talk_ends(&view, Update::Failed { reason: "stopped".into(), text: all.clone() }, cx),
            _ => {
                cx.simulate_keystrokes("escape");
                assert_eq!((phase(), talk_strip(&view, cx)), (Phase::Idle, None), "round {round}");
                // Late: nobody's.
                talk_at_once(&view, vec![Update::Partial { committed: all.clone(), tentative: String::new() }, Update::Text(all.clone())], cx);
            }
        }
        talk_later(1000, cx);
        let mut end = talk_sent(&view, "a", cx);
        let sends = enter && way == "text" && !all.trim().is_empty();
        let sent = end.last().is_some_and(|last| last == "\r");
        assert_eq!(sent, sends, "round {round}, {way}: Enter, {end:?}");
        if sent {
            end.pop();
        }
        let rest = way != "escape" && all.split_whitespace().count() > typed;
        assert_eq!(end.len(), usize::from(rest), "round {round}, {way}: {end:?}");
        if rest {
            assert_eq!(end[0].starts_with(' '), hand, "round {round}: apart from what was written by hand");
        }
        got.extend(end);
        assert!(got.iter().all(|s| s.ends_with(' ') && !s.chars().any(char::is_control)), "round {round}: {got:?}");
        let words: Vec<_> = got.iter().flat_map(|s| s.split_whitespace()).collect();
        let meant: Vec<_> = if way == "escape" { said[..typed].iter().map(String::as_str).collect() } else { all.split_whitespace().collect() };
        assert_eq!(words, meant, "round {round}, {way}");
        assert_eq!((talk_strip(&view, cx), talk_toasts(&view, cx)), (None, usize::from(way == "failed")), "round {round}");
        assert!(talk_sent(&view, "b", cx).is_empty(), "round {round}: the other terminal");
        *ways.entry((way, enter, hand, rest)).or_insert(0) += 1;
    }
    assert!(ways.len() >= 18, "{ways:?}");
}

#[test]
fn odd_texts_from_the_voice_helper_are_typed_plainly_and_never_twice() {
    in_own_process_with_a_silent_voice("voice_odd_texts");
}

#[gpui::test]
fn voice_odd_texts(cx: &mut gpui::TestAppContext) {
    use crate::voice::Update;
    if !running_alone("voice_odd_texts") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let long = "wörd ".repeat(40_000);
    let long = long.trim_end();
    let (long_typed, long_end) = (format!("{long} "), format!("{long} end"));
    // The phrases in the order they grow, all in one look with the end, and what is typed.
    let table: &[(&[&str], &str, &[&str])] = &[
        (&["one", "one two", "one two three"], "one two three four", &["one ", "two ", "three ", "four "]),
        (&["one two"], "one two", &["one two "]),
        // Only spaces and controls: nothing, and they are not in the way of what follows.
        (&["", " ", " \r\n", " \r\n\u{1b}\u{2028}"], " \r\n\u{1b}\u{2028}", &[]),
        (&["one", "one  ", "one  \n"], "one  \ntwo", &["one ", "two "]),
        (&["ls\nrm -rf /\r", "ls\nrm -rf /\r\u{1b}[201~\nx"], "ls\nrm -rf /\r\u{1b}[201~\nx\r\n", &["ls rm -rf / ", "[201~ x "]),
        (&["né", "né に", "né に 👩"], "né に 👩 é", &["né ", "に ", "👩 ", "é "]),
        (&[long], &long_end, &[&long_typed, "end "]),
        // A broken helper takes words back: what is typed stays, and none of it comes again.
        (&["one two"], "one", &["one two "]),
        (&["one two"], "", &["one two "]),
        (&["one two"], "six ten", &["one two "]),
        (&["one two", "one"], "one two three", &["one two ", "three "]),
        // The byte typing got to is inside a letter.
        (&["ab"], "aéé", &["ab "]),
        (&["ab", "aéé"], "ab c", &["ab ", "c "]),
    ];
    for failed in [false, true] {
        for (at, (phrases, end, typed)) in table.iter().enumerate() {
            talk_start(&view, "a", cx);
            let mut updates: Vec<_> = phrases.iter().map(|p| Update::Partial { committed: p.to_string(), tentative: String::new() }).collect();
            updates.push(if failed { Update::Failed { reason: "stopped".into(), text: end.to_string() } } else { Update::Text(end.to_string()) });
            talk_at_once(&view, updates, cx);
            // The bar draws whatever there is.
            cx.update(|window, cx| window.draw(cx).clear(cx));
            crate::voice::cancel();
            talk_later(500, cx);
            assert!(talk_sent(&view, "a", cx) == *typed, "row {at}, failed: {failed}");
            assert_eq!(talk_strip(&view, cx), None, "row {at}");
            talk_toasts(&view, cx);
        }
    }
    // Drawn between the updates as well, with the words gone from under the bar.
    talk_start(&view, "a", cx);
    for committed in ["ab", "aéé", "a", "", long] {
        talk_said(&view, committed, cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    crate::voice::cancel();
}

#[test]
fn voice_waits_for_every_kind_of_input_by_hand_and_for_nothing_else() {
    in_own_process_with_a_silent_voice("voice_hand_kinds");
}

#[gpui::test]
fn voice_hand_kinds(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, Update, phase};
    use gpui::{Modifiers, point, px};
    if !running_alone("voice_hand_kinds") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let pane = talk_pane(&view, "a", cx);
    let at = point(px(pane.origin.x + 60.0), px(pane.origin.y + 60.0));

    // The pointer, the wheel and the keyboard's coming and going are not writing.
    talk_start(&view, "a", cx);
    cx.simulate_click(at, Modifiers::default());
    cx.simulate_event(gpui::ScrollWheelEvent { position: at, delta: gpui::ScrollDelta::Lines(point(0.0, 3.0)), ..Default::default() });
    for slot in ["b", "a"] {
        cx.update(|window, cx| view.read(cx).terms[slot].focus.clone().focus(window, cx));
        cx.run_until_parked();
    }
    talk_sent(&view, "a", cx);
    talk_said(&view, "one", cx);
    assert_eq!(talk_sent(&view, "a", cx), ["one "], "nothing was written by hand");
    // Written in the other terminal, in each way: not this one's.
    for pasted in [false, true] {
        talk_by_hand(&view, "b", "elsewhere", pasted, cx);
    }
    talk_said(&view, "one two", cx);
    assert_eq!(talk_sent(&view, "a", cx), ["two "]);
    talk_ends(&view, Update::Text("one two".into()), cx);

    // Before any phrase, between two, and after the stop but before the last words; sent with Enter or not.
    for (text, pasted) in [("に", false), ("x ", false), ("two\nlines", true), ("a line\n", true)] {
        let gap = if text.ends_with([' ', '\n']) { "" } else { " " };
        for when in ["before", "between", "after"] {
            for enter in [false, true] {
                // Enter after the stop is `voice_enter_then_typed`'s.
                if enter && when == "after" { continue; }
                let why = format!("{text:?}, pasted: {pasted}, {when}, Enter: {enter}");
                talk_start(&view, "a", cx);
                if when != "before" {
                    talk_said(&view, "one", cx);
                    assert_eq!(talk_sent(&view, "a", cx), ["one "], "{why}: the last recording's writing is forgotten");
                }
                if when == "after" {
                    talk_run(&view, "voice.toggle", false, cx);
                }
                talk_by_hand(&view, "a", text, pasted, cx);
                assert_eq!(talk_sent(&view, "a", cx).len(), 1, "{why}");
                talk_said(&view, "one two", cx);
                talk_later(3000, cx);
                assert!(talk_sent(&view, "a", cx).is_empty(), "{why}");
                if enter {
                    cx.simulate_keystrokes("enter");
                    talk_enter_up(cx);
                    assert_eq!(phase(), Phase::Finishing);
                }
                talk_ends(&view, Update::Text("one two".into()), cx);
                let rest = if when == "before" { "one two " } else { "two " };
                assert_eq!(talk_sent(&view, "a", cx), [format!("{gap}{rest}")], "{why}");
                talk_later(199, cx);
                assert!(talk_sent(&view, "a", cx).is_empty(), "{why}: too early");
                talk_later(1, cx);
                assert_eq!(talk_sent(&view, "a", cx), if enter { vec!["\r"] } else { vec![] }, "{why}");
            }
        }
    }

    // Esc after writing: what is there stays, the waiting words are gone.
    talk_start(&view, "a", cx);
    talk_said(&view, "one", cx);
    cx.simulate_keystrokes("x");
    talk_said(&view, "one two", cx);
    talk_run(&view, "voice.toggle", false, cx);
    cx.simulate_keystrokes("escape");
    talk_feed(&view, Update::Text("one two".into()), cx);
    talk_later(500, cx);
    assert_eq!((talk_sent(&view, "a", cx), phase()), (vec!["one ".to_owned(), "x".to_owned()], Phase::Idle));

    // The window loses the keyboard: it stops, and only the rest follows, without Enter.
    talk_start(&view, "a", cx);
    talk_said(&view, "one", cx);
    cx.deactivate_window();
    cx.run_until_parked();
    assert_eq!(phase(), Phase::Finishing);
    talk_said(&view, "one two", cx);
    talk_ends(&view, Update::Text("one two three".into()), cx);
    talk_later(500, cx);
    assert_eq!(talk_sent(&view, "a", cx), ["one ", "two ", "three "]);
}

#[test]
fn what_is_written_after_voices_enter_is_not_sent_with_it() {
    in_own_process_with_a_silent_voice("voice_enter_then_typed");
}

#[gpui::test]
fn voice_enter_then_typed(cx: &mut gpui::TestAppContext) {
    use crate::voice::Update;
    if !running_alone("voice_enter_then_typed") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let start = |cx: &mut gpui::VisualTestContext| {
        talk_start(&view, "a", cx);
        talk_said(&view, "one", cx);
        talk_later(1000, cx);
        cx.simulate_keystrokes("enter");
        talk_enter_up(cx);
        cx.simulate_keystrokes("x");
        assert_eq!(talk_sent(&view, "a", cx), ["one ", "x"]);
    };
    // Enter once more after it: that is meant.
    start(cx);
    cx.simulate_keystrokes("enter");
    talk_enter_up(cx);
    talk_ends(&view, Update::Text("one".into()), cx);
    talk_later(500, cx);
    assert_eq!(talk_sent(&view, "a", cx), ["\r"]);
    // VADR-24: dropped if anything was typed in between.
    let mut sent = Vec::new();
    for (end, rest) in [("one", None), ("one two", Some(" two "))] {
        start(cx);
        talk_ends(&view, Update::Text(end.into()), cx);
        talk_later(500, cx);
        let mut got = talk_sent(&view, "a", cx);
        if let Some(rest) = rest {
            assert_eq!(got.remove(0), rest);
        }
        sent.push((end, got));
    }
    assert!(sent.iter().all(|(_, got)| got.is_empty()), "the x was sent, which nobody asked for: {sent:?}");
}

/// Two panes that show one terminal, `a` with the keyboard.
fn open_talk_twins(cx: &mut gpui::TestAppContext) -> (gpui::Entity<super::AppWindow>, &mut gpui::VisualTestContext) {
    let pane = |id: &str| serde_json::json!({"id": id, "type": "block", "content": {"terminal": "there/t"}});
    let (view, cx) = open_talk_window(cx, serde_json::json!({"id": "root", "type": "row", "children": [pane("a"), pane("b")]}));
    talk_focus(&view, "a", cx);
    (view, cx)
}

#[test]
fn a_terminal_shown_in_two_panes_gets_what_is_said_once() {
    in_own_process_with_a_silent_voice("voice_two_panes");
}

#[gpui::test]
fn voice_two_panes(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, Update, phase};
    if !running_alone("voice_two_panes") { return; }
    let (view, cx) = open_talk_twins(cx);
    let both = |cx: &mut gpui::VisualTestContext| [talk_sent(&view, "a", cx), talk_sent(&view, "b", cx)].concat();
    for enter_in in ["a", "b"] {
        talk_start(&view, "a", cx);
        talk_said(&view, "one", cx);
        assert_eq!(both(cx), ["one "]);
        cx.update(|window, cx| view.read(cx).terms[enter_in].focus.clone().focus(window, cx));
        cx.simulate_keystrokes("enter");
        talk_enter_up(cx);
        assert_eq!(phase(), Phase::Finishing, "it is the same terminal in {enter_in}");
        talk_ends(&view, Update::Text("one two".into()), cx);
        talk_later(199, cx);
        assert_eq!(both(cx), ["two "]);
        talk_later(1, cx);
        assert_eq!(both(cx), ["\r"], "sent once from {enter_in}");
    }
    // Written in either pane: both wait.
    for slot in ["a", "b"] {
        talk_start(&view, "a", cx);
        talk_by_hand(&view, slot, "x", false, cx);
        assert_eq!(both(cx), ["x"]);
        talk_said(&view, "one", cx);
        assert!(both(cx).is_empty(), "{slot}");
        talk_ends(&view, Update::Text("one".into()), cx);
        assert_eq!(both(cx), [" one "], "{slot}");
    }
}

#[test]
fn writing_in_either_pane_of_one_terminal_counts_the_same_for_voice() {
    in_own_process_with_a_silent_voice("voice_two_panes_by_hand");
}

#[gpui::test]
fn voice_two_panes_by_hand(cx: &mut gpui::TestAppContext) {
    use crate::voice::Update;
    if !running_alone("voice_two_panes_by_hand") { return; }
    let (view, cx) = open_talk_twins(cx);
    let both = |cx: &mut gpui::VisualTestContext| [talk_sent(&view, "a", cx), talk_sent(&view, "b", cx)].concat();
    // Which of the panes is asked first changes from run to run: each case is tried from both.
    let mut wrong = Vec::new();
    for (first, last) in [("a", "b"), ("b", "a")] {
        // The space before the rest goes by what was written last.
        for (texts, meant) in [([" ", "x"], " one "), (["x", " "], "one ")] {
            talk_start(&view, "a", cx);
            talk_by_hand(&view, first, texts[0], false, cx);
            talk_by_hand(&view, last, texts[1], false, cx);
            both(cx);
            talk_ends(&view, Update::Text("one".into()), cx);
            let got = both(cx);
            if got != [meant] {
                wrong.push(format!("{texts:?} written in {first}, then {last}: {got:?}"));
            }
        }
        // Something written within the 200 ms before Enter drops it.
        talk_start(&view, "a", cx);
        cx.simulate_keystrokes("enter");
        talk_enter_up(cx);
        talk_ends(&view, Update::Text("one".into()), cx);
        talk_later(100, cx);
        talk_by_hand(&view, last, "x", false, cx);
        both(cx);
        talk_later(500, cx);
        let got = both(cx);
        if !got.is_empty() {
            wrong.push(format!("x written in {last} was sent: {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn voice_goes_on_behind_another_tab_and_keeps_only_the_rest_when_its_pane_closes() {
    in_own_process_with_a_silent_voice("voice_phrases_and_tabs");
}

#[gpui::test]
fn voice_phrases_and_tabs(cx: &mut gpui::TestAppContext) {
    use crate::model::Tab;
    use crate::voice::{Phase, Update, phase};
    if !running_alone("voice_phrases_and_tabs") { return; }
    let (view, cx) = open_talk_window(cx, serde_json::json!({"id": "main", "type": "block", "content": {"tab": "active"}}));
    let change = |cx: &mut gpui::VisualTestContext, f: &dyn Fn(&mut super::AppWindow)| {
        cx.update(|window, cx| view.update(cx, |this, cx| {
            f(this);
            this.sync(window, cx);
        }));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    };
    change(cx, &|this| {
        this.model.add_space("s1", "one", "", Tab::new("a", "a", "pa", "t1"));
        this.model.add_tab("s1", Tab::new("b", "b", "pb", "t2"));
        this.model.select_tab("a");
    });
    talk_start(&view, "pa", cx);
    talk_said(&view, "one", cx);
    change(cx, &|this| assert!(this.model.select_tab("b")));
    talk_said(&view, "one two", cx);
    talk_focus(&view, "pb", cx);
    // Its Enter and its letters are the shown terminal's own.
    cx.simulate_keystrokes("x enter");
    talk_enter_up(cx);
    assert_eq!((talk_sent(&view, "pb", cx), phase()), (vec!["x".to_owned(), "\r".to_owned()], Phase::Listening));
    talk_said(&view, "one two three", cx);
    change(cx, &|this| assert!(this.model.select_tab("a")));
    talk_said(&view, "one two three four", cx);
    assert_eq!(talk_sent(&view, "pa", cx), ["one ", "two ", "three ", "four "]);

    // Closed in the middle: the next phrase ends it, and only what the terminal never got is kept.
    change(cx, &|this| { this.model.remove_pane("pa"); });
    assert!(view.read_with(cx, |this, _| !this.terms.contains_key("pa")));
    talk_said(&view, "one two three four five", cx);
    assert_eq!(phase(), Phase::Finishing);
    talk_ends(&view, Update::Text("one two three four five six".into()), cx);
    talk_later(500, cx);
    assert_eq!(talk_strip(&view, cx).as_deref(), Some("kept:five six"));
    assert!(talk_sent(&view, "pb", cx).is_empty(), "not into the terminal that is there now");
    // A recording after that has nothing of it.
    talk_start(&view, "pb", cx);
    talk_ends(&view, Update::Text("new".into()), cx);
    assert_eq!((talk_sent(&view, "pb", cx), talk_strip(&view, cx)), (vec!["new ".to_owned()], None));
}

#[test]
fn a_voice_recording_stops_at_once_when_its_terminal_is_closed() {
    in_own_process_with_a_silent_voice("voice_pane_closed");
}

#[gpui::test]
fn voice_pane_closed(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, phase};
    if !running_alone("voice_pane_closed") { return; }
    let (view, cx) = open_talk_terminals(cx);
    talk_start(&view, "a", cx);
    // Reconnecting, or its program ended with nothing said: the pane is still there.
    view.update(cx, |this, cx| this.terms["a"].view.update(cx, |t, _| t.lost = true));
    talk_tick(cx);
    assert_eq!(phase(), Phase::Listening);
    cx.update(|window, cx| view.update(cx, |this, cx| {
        drop(this.terms.remove("a"));
        this.focus.focus(window, cx);
    }));
    talk_tick(cx);
    assert_eq!(phase(), Phase::Finishing);
    crate::voice::cancel();
}

#[test]
fn a_voice_recording_ends_with_its_program_also_after_writing_by_hand() {
    in_own_process_with_a_silent_voice("voice_program_ended");
}

#[gpui::test]
fn voice_program_ended(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, Update, phase};
    if !running_alone("voice_program_ended") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let mut phases = Vec::new();
    for keys in ["", "ctrl-d"] {
        talk_start(&view, "a", cx);
        talk_said(&view, "one", cx);
        if !keys.is_empty() {
            cx.simulate_keystrokes(keys);
        }
        view.update(cx, |this, cx| this.terms["a"].view.update(cx, |t, _| t.ended = Some("exited".into())));
        talk_said(&view, "one two", cx);
        phases.push((keys, phase()));
        talk_ends(&view, Update::Text("one two three".into()), cx);
        assert_eq!(talk_strip(&view, cx).as_deref(), Some("kept:two three"), "{keys:?}: nothing said is lost");
        talk_sent(&view, "a", cx);
    }
    // VADR-29: terminal gone, the recording ends.
    assert!(phases.iter().all(|(_, phase)| *phase == Phase::Finishing), "the microphone stays on for a terminal that is gone: {phases:?}");
}

#[test]
fn a_voice_shortcut_of_the_persons_own_taps_and_holds_like_the_shipped_one() {
    in_own_process_with_a_silent_voice("voice_own_shortcut");
}

#[gpui::test]
fn voice_own_shortcut(cx: &mut gpui::TestAppContext) {
    use crate::voice::{DEFAULT_SHORTCUT, Phase, phase};
    if !running_alone("voice_own_shortcut") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let set = |keys: &str, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.voice.shortcut = keys.into(), window, cx)));
        cx.run_until_parked();
    };
    // One of them has voice's own Enter as its key.
    for keys in ["alt-shift-f9", "ctrl-alt-enter", "f8"] {
        set(keys, cx);
        talk_focus(&view, "a", cx);
        crate::voice::cancel();
        talk_tick(cx);
        talk_sent(&view, "a", cx);
        let stroke = gpui::Keystroke::parse(keys).unwrap();
        let down = |is_held: bool, cx: &mut gpui::VisualTestContext| cx.simulate_event(gpui::KeyDownEvent { keystroke: stroke.clone(), is_held, prefer_character_input: false });
        let up = |cx: &mut gpui::VisualTestContext| {
            cx.simulate_event(gpui::KeyUpEvent { keystroke: stroke.clone() });
            // On X11 a press at once after it is a repeat.
            if cfg!(any(target_os = "linux", target_os = "freebsd")) {
                talk_later(crate::voice::shortcut::BOUNCE.as_millis() as u64, cx);
            }
        };
        // Press, press, with no time between them and the modifiers down all along: one starts, one stops.
        for now in [Phase::Listening, Phase::Finishing] {
            down(false, cx);
            down(true, cx);
            down(true, cx);
            assert_eq!(phase(), now, "{keys}");
            talk_held(&view, false, cx);
            up(cx);
            assert_eq!(phase(), now, "{keys} let go");
            assert!(view.read_with(cx, |this, _| this.talk.held.is_none()), "{keys}");
        }
        crate::voice::cancel();
        talk_tick(cx);
        // Held, it stops as it is let go; and the shipped one does nothing now.
        cx.simulate_keystrokes(DEFAULT_SHORTCUT);
        assert_eq!(phase(), Phase::Idle, "{keys} replaced it");
        talk_sent(&view, "a", cx);
        down(false, cx);
        // Changed while it is down: the one pressed still counts.
        set("alt-f10", cx);
        talk_held(&view, true, cx);
        assert_eq!(phase(), Phase::Listening, "{keys}");
        up(cx);
        assert_eq!(phase(), Phase::Finishing, "{keys} held and let go");
        assert!(talk_sent(&view, "a", cx).is_empty(), "{keys} is not for the terminal");
    }
    crate::voice::cancel();
}

#[test]
fn nothing_that_happens_during_a_drag_of_the_voice_bar_loses_it_or_its_place() {
    in_own_process_with_a_silent_voice("voice_bar_odd_drags");
}

#[gpui::test]
fn voice_bar_odd_drags(cx: &mut gpui::TestAppContext) {
    use super::movable::{place_of, remember_voice, voice_place};
    use crate::voice::{Phase, Update, phase};
    use gpui::{Modifiers, MouseButton, point, px, size};
    if !running_alone("voice_bar_odd_drags") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let file = crate::mods::app_dir().join("windows.json");
    let dragged = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |this, _| this.win_drag.as_ref().map(|d| d.id.clone()));
    let grip = |bar: gpui::Bounds<f32>| (bar.origin.x + 8.0, bar.origin.y + 10.0);
    let press = |at: (f32, f32), button: MouseButton, click_count: usize, cx: &mut gpui::VisualTestContext| {
        cx.simulate_event(gpui::MouseDownEvent { position: point(px(at.0), px(at.1)), modifiers: Modifiers::default(), button, click_count, first_mouse: false });
        cx.run_until_parked();
    };
    let zoom = |zoom: f32, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.zoom = zoom, window, cx)));
        cx.run_until_parked();
    };

    // More that is no place, and none of it a panic.
    for text in [r#"{"voice": [NaN, 0]}"#, r#"{"voice": [1e999, 0]}"#, r#"{"voice": [null, null]}"#, r#"{"voice": [true, false]}"#, r#"{"voice": [[0], [0]]}"#, r#"{"voice": {"x": 0, "y": 0}}"#, r#"{"voice": "0.5,0.5"}"#, r#"{"voice": 0.5}"#, "null", "\u{feff}{}"] {
        std::fs::write(&file, text).unwrap();
        assert_eq!(voice_place(), None, "{text}");
        // And over it a good one can be saved.
        remember_voice(Some(point(0.25, 1.0)));
        assert_eq!(voice_place(), Some(point(0.25, 1.0)), "{text}");
    }
    std::fs::write(&file, b"\xff\xfe\0{").unwrap();
    assert_eq!(voice_place(), None);

    // Other buttons do not drag, nor does a move with none; the terminal under it gets nothing.
    std::fs::write(&file, r#"{"places": {"other": [3, 4]}, "voice": "bad"}"#).unwrap();
    talk_start(&view, "b", cx);
    let home = talk_bar(cx);
    let at = grip(home);
    talk_focus(&view, "a", cx);
    for button in [MouseButton::Right, MouseButton::Middle] {
        press(at, button, 1, cx);
        assert_eq!(dragged(cx), None, "{button:?}");
        cx.simulate_mouse_move(point(px(300.0), px(200.0)), button, Modifiers::default());
        cx.simulate_mouse_up(point(px(300.0), px(200.0)), button, Modifiers::default());
        // Twice quickly is no double-click of the left one.
        press(at, button, 2, cx);
        cx.simulate_mouse_up(point(px(at.0), px(at.1)), button, Modifiers::default());
        assert_eq!((talk_bar(cx), voice_place()), (home, None), "{button:?}");
    }
    assert!(cx.update(|window, cx| view.read(cx).terms["a"].focus.is_focused(window)));
    assert!(["a", "b"].iter().all(|slot| talk_sent(&view, slot, cx).is_empty()));
    let kept_file = std::fs::read_to_string(&file).unwrap();
    assert!(kept_file.contains("\"bad\""), "nothing was saved: {kept_file}");

    // During a drag: another button, a key, a phrase, a smaller window and another zoom.
    talk_drag(at, (600.0, 450.0), cx);
    press((600.0, 450.0), MouseButton::Right, 1, cx);
    cx.simulate_mouse_up(point(px(600.0), px(450.0)), MouseButton::Right, Modifiers::default());
    cx.simulate_keystrokes("x");
    assert_eq!(talk_sent(&view, "a", cx), ["x"], "a key goes to the terminal with the keyboard");
    talk_said(&view, "one", cx);
    assert_eq!(talk_sent(&view, "b", cx), ["one "]);
    for (width, height, scale) in [(1200.0, 900.0, 1.0), (640.0, 480.0, 1.0), (640.0, 480.0, 1.5), (300.0, 200.0, 1.0), (1000.0, 700.0, 0.5), (1000.0, 700.0, 1.0)] {
        cx.simulate_resize(size(px(width), px(height)));
        zoom(scale, cx);
        let bar = talk_bar(cx);
        assert_eq!(dragged(cx).as_deref(), Some("voice:bar"), "{width} x {height} at {scale}");
        assert!(bar.origin.x >= 0.0 && bar.origin.y >= 0.0 && bar.origin.x + bar.size.width <= width + 1.0 && bar.origin.y + bar.size.height <= height + 1.0, "{bar:?} in {width} x {height} at {scale}");
    }
    let before = talk_bar(cx);
    talk_drop((600.0, 450.0), cx);
    assert!(talk_same_place(talk_bar(cx), before), "it does not jump as it is let go");
    let place = voice_place().expect("saved");
    assert!((place.x - before.origin.x / (1000.0 - 460.0)).abs() < 0.01 && (place.y - before.origin.y / (700.0 - 52.0)).abs() < 0.01, "{place:?}");
    assert_eq!(place_of("other"), Some(point(px(3.0), px(4.0))), "the app's windows keep theirs");
    cx.simulate_resize(size(px(1200.0), px(900.0)));
    cx.run_until_parked();

    // Begun on a button it moves nothing, a double-click there forgets nothing, and let go elsewhere it is no click.
    let button = talk_card(cx).button.expect("the pointer is over the bar");
    let on = (button.origin.x + button.size.width / 2.0, button.origin.y + button.size.height / 2.0);
    let here = talk_bar(cx);
    for count in [1, 2] {
        press(on, MouseButton::Left, count, cx);
        assert_eq!(dragged(cx), None);
        cx.simulate_mouse_move(point(px(100.0), px(100.0)), MouseButton::Left, Modifiers::default());
        talk_drop((100.0, 100.0), cx);
        assert_eq!((talk_bar(cx), voice_place(), phase()), (here, Some(place), Phase::Listening), "press {count}");
    }

    // The terminal goes during a drag: the words to copy stay where the bar was dragged to.
    talk_drag(grip(here), (200.0, 300.0), cx);
    let there = talk_bar(cx);
    view.update(cx, |this, cx| this.terms["b"].view.update(cx, |t, _| t.lost = true));
    talk_ends(&view, Update::Text("one two".into()), cx);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!((dragged(cx), talk_strip(&view, cx).as_deref()), (None, Some("kept:two")));
    cx.simulate_mouse_move(point(px(900.0), px(100.0)), MouseButton::Left, Modifiers::default());
    talk_drop((900.0, 100.0), cx);
    let kept = talk_bar(cx);
    assert!((kept.origin.x - there.origin.x).abs() <= 1.0 && (kept.origin.y - there.origin.y).abs() <= 6.0, "{kept:?}, not {there:?}");

    // A window of the app is dragged while a recording ends: it goes on, and the bar's place is not touched.
    remember_voice(None);
    talk_start(&view, "a", cx);
    cx.update(|window, cx| view.update(cx, |this, cx| this.open_overlay("w1".into(), serde_json::json!({"kind": "window", "mod": "fixture", "width": 200, "height": 150, "at": {"x": 40, "y": 40}}), window, cx)));
    talk_settles(cx);
    let own = view.read_with(cx, |this, _| this.bounds.borrow()["overlay:w1"]).center();
    let own = (f32::from(own.x), f32::from(own.y));
    talk_drag(own, (own.0 + 30.0, own.1 + 20.0), cx);
    assert_eq!(dragged(cx).as_deref(), Some("w1"));
    talk_ends(&view, Update::Text("said".into()), cx);
    talk_settles(cx);
    assert_eq!((dragged(cx).as_deref(), talk_pill(cx)), (Some("w1"), None));
    cx.simulate_mouse_move(point(px(own.0 + 60.0), px(own.1 + 50.0)), MouseButton::Left, Modifiers::default());
    talk_drop((own.0 + 60.0, own.1 + 50.0), cx);
    let moved = view.read_with(cx, |this, _| this.overlays.iter().find(|o| o.id == "w1").and_then(|o| o.place)).unwrap();
    assert!((f32::from(moved.x) - 100.0).abs() <= 1.0 && (f32::from(moved.y) - 90.0).abs() <= 1.0, "{moved:?}");
    assert_eq!((voice_place(), dragged(cx)), (None, None));
}

fn talk_mode(view: &gpui::Entity<super::AppWindow>, mode: crate::voice::shortcut::Mode, cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.voice.mode = mode, window, cx)));
    cx.run_until_parked();
}

/// The shortcut pressed and let go, quickly.
fn talk_tap(view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext) {
    cx.simulate_keystrokes(crate::voice::DEFAULT_SHORTCUT);
    talk_held(view, false, cx);
    talk_key_up("m", cx);
}

/// Whether the bar says that another recording follows.
fn talk_again(view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext) -> bool {
    view.read_with(cx, |this, _| this.voice_hint()).is_some_and(|hint| hint.starts_with("Then listening again"))
}

/// `key` pressed and let go with the shortcut's modifiers, as it comes while they are still down.
fn talk_with_modifiers(key: &str, cx: &mut gpui::VisualTestContext) {
    let mut keystroke = gpui::Keystroke::parse(crate::voice::DEFAULT_SHORTCUT).unwrap();
    keystroke.key = key.into();
    cx.simulate_event(gpui::KeyDownEvent { keystroke: keystroke.clone(), is_held: false, prefer_character_input: false });
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
}

#[test]
fn voice_starts_and_stops_twenty_times_however_soon_the_next_press_comes() {
    in_own_process_with_a_silent_voice("voice_twenty_times");
}

#[gpui::test]
fn voice_twenty_times(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, Update, phase};
    if !running_alone("voice_twenty_times") { return; }
    let (view, cx) = open_talk_terminals(cx);
    talk_mode(&view, crate::voice::shortcut::Mode::Toggle, cx);
    // None: the next is asked for before the words are in.
    for wait in [None, Some(0), Some(1000), Some(5000)] {
        for round in 0..20 {
            let why = format!("wait {wait:?}, round {round}");
            if wait.is_some() || round == 0 {
                talk_tap(&view, cx);
            }
            assert_eq!((phase(), talk_strip(&view, cx).as_deref()), (Phase::Listening, Some("there/a")), "{why}");
            talk_feed(&view, Update::Level(0.5), cx);
            talk_tap(&view, cx);
            assert_eq!(phase(), Phase::Finishing, "{why}");
            if wait.is_none() {
                talk_tap(&view, cx);
                assert!(phase() == Phase::Finishing && talk_again(&view, cx), "{why}");
            }
            // The recorder is idle as it gives the text.
            crate::voice::cancel();
            talk_feed(&view, Update::Text(format!("words {round}")), cx);
            assert_eq!((talk_sent(&view, "a", cx), talk_toasts(&view, cx)), (vec![format!("words {round} ")], 0), "{why}");
            if let Some(ms) = wait {
                assert_eq!((phase(), talk_strip(&view, cx)), (Phase::Idle, None), "{why}");
                if ms > 0 {
                    talk_later(ms, cx);
                }
                assert_eq!((phase(), talk_strip(&view, cx)), (Phase::Idle, None), "{why}: it starts by itself");
            }
        }
        crate::voice::cancel();
        talk_tick(cx);
    }
}

#[test]
fn a_microphone_that_fails_tells_each_press_once_and_the_next_one_works() {
    in_own_process_with_a_silent_voice("voice_mic_fails");
}

#[gpui::test]
fn voice_mic_fails(cx: &mut gpui::TestAppContext) {
    use crate::voice::shortcut::Mode;
    use crate::voice::{DEFAULT_SHORTCUT, Phase, Update, phase};
    if !running_alone("voice_mic_fails") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let fails = |cx: &mut gpui::VisualTestContext| {
        crate::voice::cancel();
        talk_feed(&view, Update::Failed { reason: "The microphone couldn't start. Try again.".into(), text: String::new() }, cx);
    };
    for mode in [Mode::Toggle, Mode::Hold, Mode::Auto] {
        talk_mode(&view, mode, cx);
        // The first works, eight fail with the keys down, and the one after them works.
        for press in 0..10 {
            let why = format!("{mode:?}, press {press}");
            cx.simulate_keystrokes(DEFAULT_SHORTCUT);
            assert_eq!((phase(), talk_toasts(&view, cx)), (Phase::Listening, 0), "{why}");
            if (1..9).contains(&press) {
                fails(cx);
                assert_eq!((phase(), talk_strip(&view, cx), talk_toasts(&view, cx)), (Phase::Idle, None, 1), "{why}");
                // Still down for long: its repeats and its end are nothing.
                talk_repeat(cx);
                talk_repeat(cx);
                talk_held(&view, true, cx);
                talk_key_up("m", cx);
                talk_later(5000, cx);
                assert_eq!((phase(), talk_strip(&view, cx), talk_toasts(&view, cx)), (Phase::Idle, None, 0), "{why}, let go");
            } else {
                talk_key_up("m", cx);
                crate::voice::cancel();
                talk_tick(cx);
            }
        }
    }
    crate::voice::cancel();
}

#[test]
fn a_recording_asked_for_begins_after_a_failure_too_and_not_without_its_terminal_or_voice() {
    in_own_process_with_a_silent_voice("voice_again_odd");
}

#[gpui::test]
fn voice_again_odd(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, Update, phase};
    if !running_alone("voice_again_odd") { return; }
    let (view, cx) = open_talk_terminals(cx);
    talk_mode(&view, crate::voice::shortcut::Mode::Toggle, cx);
    let asked = |next: &str, cx: &mut gpui::VisualTestContext| {
        talk_start(&view, "a", cx);
        talk_run(&view, "voice.toggle", false, cx);
        talk_focus(&view, next, cx);
        talk_run(&view, "voice.toggle", false, cx);
        assert!(phase() == Phase::Finishing && talk_again(&view, cx));
        talk_sent(&view, "a", cx);
        talk_toasts(&view, cx);
    };
    // The last words fail: told once, what there is of them is typed, and the next begins.
    for text in ["", "some of it"] {
        asked("b", cx);
        crate::voice::cancel();
        talk_feed(&view, Update::Failed { reason: "Voice typing stopped".into(), text: text.into() }, cx);
        assert_eq!((phase(), talk_strip(&view, cx).as_deref(), talk_toasts(&view, cx)), (Phase::Listening, Some("there/b"), 1), "{text:?}");
        assert_eq!(talk_sent(&view, "a", cx).concat(), if text.is_empty() { "" } else { "some of it " });
        assert!(!talk_again(&view, cx));
    }

    // Enter sends the last words all the same, once, and is not the next recording's.
    asked("a", cx);
    cx.simulate_keystrokes("enter");
    talk_enter_up(cx);
    crate::voice::cancel();
    talk_feed(&view, Update::Text("send this".into()), cx);
    assert_eq!((phase(), talk_strip(&view, cx).as_deref()), (Phase::Listening, Some("there/a")));
    talk_later(300, cx);
    assert_eq!(talk_sent(&view, "a", cx), ["send this ", "\r"]);
    crate::voice::cancel();
    talk_feed(&view, Update::Text("not this".into()), cx);
    talk_later(300, cx);
    assert_eq!(talk_sent(&view, "a", cx), ["not this "]);

    // Voice turned off meanwhile, and on again: nothing is left of it.
    asked("b", cx);
    let on = |on: bool, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.voice.enabled = on, window, cx)));
        cx.run_until_parked();
    };
    on(false, cx);
    talk_tick(cx);
    on(true, cx);
    talk_later(5000, cx);
    assert_eq!((phase(), talk_strip(&view, cx), talk_toasts(&view, cx)), (Phase::Idle, None, 0));

    // Its terminal closed: the last words still come, then the reason, once.
    asked("b", cx);
    view.update(cx, |this, _| drop(this.terms.remove("b")));
    crate::voice::cancel();
    talk_feed(&view, Update::Text("last words".into()), cx);
    talk_later(5000, cx);
    assert_eq!((phase(), talk_strip(&view, cx), talk_toasts(&view, cx)), (Phase::Idle, None, 1));
    assert_eq!(talk_sent(&view, "a", cx), ["last words "]);
    talk_start(&view, "a", cx);
    assert!(!talk_again(&view, cx));
    crate::voice::cancel();
}

#[test]
fn a_recording_ended_from_outside_takes_the_one_asked_for_with_it_at_once() {
    in_own_process_with_a_silent_voice("voice_again_cancelled");
}

#[gpui::test]
fn voice_again_cancelled(cx: &mut gpui::TestAppContext) {
    use crate::voice::{Phase, phase};
    if !running_alone("voice_again_cancelled") { return; }
    let (view, cx) = open_talk_terminals(cx);
    talk_mode(&view, crate::voice::shortcut::Mode::Toggle, cx);
    talk_start(&view, "a", cx);
    talk_tap(&view, cx);
    talk_tap(&view, cx);
    assert!(phase() == Phase::Finishing && talk_again(&view, cx));
    // As by `app.update` or a model deleted, and a press before the bar's next look.
    crate::voice::cancel();
    talk_tap(&view, cx);
    let said = (phase(), talk_again(&view, cx));
    crate::voice::cancel();
    assert_eq!(said, (Phase::Listening, false), "it says that another follows, and none was asked for");
}

#[test]
fn a_window_left_with_the_voice_shortcut_down_forgets_the_hold() {
    in_own_process_with_a_silent_voice("voice_left_holding");
}

#[gpui::test]
fn voice_left_holding(cx: &mut gpui::TestAppContext) {
    use crate::voice::shortcut::Mode;
    use crate::voice::{DEFAULT_SHORTCUT, Phase, phase};
    if !running_alone("voice_left_holding") { return; }
    let (view, cx) = open_talk_terminals(cx);
    for mode in [Mode::Toggle, Mode::Hold, Mode::Auto] {
        talk_mode(&view, mode, cx);
        cx.simulate_keystrokes(DEFAULT_SHORTCUT);
        talk_held(&view, true, cx);
        cx.deactivate_window();
        assert_eq!(phase(), Phase::Finishing, "{mode:?}");
        // Let go elsewhere, or heard of only after coming back.
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        talk_key_up("m", cx);
        cx.simulate_modifiers_change(gpui::Modifiers::default());
        assert!(phase() == Phase::Finishing && !talk_again(&view, cx), "{mode:?}");
        crate::voice::cancel();
        talk_later(1000, cx);
        assert_eq!((phase(), talk_strip(&view, cx), talk_toasts(&view, cx)), (Phase::Idle, None, 0), "{mode:?}");
        // The next press is an ordinary one.
        cx.simulate_keystrokes(DEFAULT_SHORTCUT);
        assert_eq!(phase(), Phase::Listening, "{mode:?}");
        talk_held(&view, true, cx);
        talk_key_up("m", cx);
        assert_eq!(phase(), if mode == Mode::Toggle { Phase::Listening } else { Phase::Finishing }, "{mode:?}");
        crate::voice::cancel();
        talk_tick(cx);
    }
}

#[test]
fn the_voice_shortcuts_repeats_after_coming_back_to_the_window_start_nothing() {
    in_own_process_with_a_silent_voice("voice_back_holding");
}

#[gpui::test]
fn voice_back_holding(cx: &mut gpui::TestAppContext) {
    use crate::voice::{DEFAULT_SHORTCUT, Phase, phase};
    if !running_alone("voice_back_holding") { return; }
    let (view, cx) = open_talk_terminals(cx);
    talk_mode(&view, crate::voice::shortcut::Mode::Toggle, cx);
    let mut odd = Vec::new();
    for words_in in [false, true] {
        cx.simulate_keystrokes(DEFAULT_SHORTCUT);
        // Another program takes the keyboard for a moment; the keys stay down.
        cx.deactivate_window();
        if words_in {
            crate::voice::cancel();
            talk_tick(cx);
        }
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let before = phase();
        assert_eq!(before, if words_in { Phase::Idle } else { Phase::Finishing });
        talk_repeat(cx);
        odd.push((before, phase(), talk_again(&view, cx)));
        talk_key_up("m", cx);
        crate::voice::cancel();
        talk_tick(cx);
    }
    assert_eq!(odd, [(Phase::Finishing, Phase::Finishing, false), (Phase::Idle, Phase::Idle, false)], "before, after one repeat, another asked for");
}

#[test]
fn escape_and_enter_with_the_voice_shortcut_down_leave_nothing_for_its_release() {
    in_own_process_with_a_silent_voice("voice_keys_while_down");
}

#[gpui::test]
fn voice_keys_while_down(cx: &mut gpui::TestAppContext) {
    use crate::voice::shortcut::Mode;
    use crate::voice::{DEFAULT_SHORTCUT, Phase, Update, phase};
    if !running_alone("voice_keys_while_down") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let let_go = |cx: &mut gpui::VisualTestContext| {
        talk_held(&view, true, cx);
        talk_key_up("m", cx);
        cx.simulate_modifiers_change(gpui::Modifiers::default());
    };
    for mode in [Mode::Toggle, Mode::Hold, Mode::Auto] {
        talk_mode(&view, mode, cx);
        for stage in ["listening", "asking", "finishing", "asked for"] {
            let why = format!("{mode:?}, {stage}");
            talk_focus(&view, "a", cx);
            talk_sent(&view, "a", cx);
            cx.simulate_keystrokes(DEFAULT_SHORTCUT);
            match stage {
                "asking" => talk_feed(&view, Update::Asking, cx),
                "finishing" | "asked for" => {
                    talk_run(&view, "voice.toggle", false, cx);
                    if stage == "asked for" {
                        talk_run(&view, "voice.toggle", false, cx);
                    }
                }
                _ => {}
            }
            talk_with_modifiers("escape", cx);
            if stage == "asked for" {
                assert!(phase() == Phase::Finishing && !talk_again(&view, cx), "{why}: only the next is taken back");
                talk_with_modifiers("escape", cx);
            }
            assert_eq!((phase(), talk_strip(&view, cx)), (Phase::Idle, None), "{why}");
            let_go(cx);
            talk_later(1000, cx);
            assert_eq!((phase(), talk_strip(&view, cx), talk_toasts(&view, cx)), (Phase::Idle, None, 0), "{why}, let go");
            assert!(talk_sent(&view, "a", cx).is_empty(), "{why}: nothing is the terminal's");

            // Enter: stops and sends once; under the system's question it is not voice's.
            if stage == "asking" || stage == "asked for" {
                continue;
            }
            cx.simulate_keystrokes(DEFAULT_SHORTCUT);
            if stage == "finishing" {
                talk_run(&view, "voice.toggle", false, cx);
            }
            talk_with_modifiers("enter", cx);
            assert_eq!(phase(), Phase::Finishing, "{why}, Enter");
            let_go(cx);
            assert!(phase() == Phase::Finishing && !talk_again(&view, cx), "{why}, Enter, let go");
            crate::voice::cancel();
            talk_feed(&view, Update::Text("words".into()), cx);
            talk_later(300, cx);
            assert_eq!((talk_sent(&view, "a", cx), phase()), (vec!["words ".to_owned(), "\r".to_owned()], Phase::Idle), "{why}");
        }
        // Letting go leaves the system's question be; a press takes it back.
        cx.simulate_keystrokes(DEFAULT_SHORTCUT);
        talk_feed(&view, Update::Asking, cx);
        let_go(cx);
        assert_eq!((phase(), talk_strip(&view, cx).as_deref()), (Phase::Listening, Some("there/a")), "{mode:?}, asking");
        cx.simulate_keystrokes(DEFAULT_SHORTCUT);
        assert_eq!((phase(), talk_strip(&view, cx)), (Phase::Idle, None), "{mode:?}, asking");
        let_go(cx);
        assert_eq!(phase(), Phase::Idle, "{mode:?}, asking");
        // Turned off with the keys down.
        cx.simulate_keystrokes(DEFAULT_SHORTCUT);
        cx.update(|window, cx| view.update(cx, |this, cx| this.write_person(|p| p.voice.enabled = false, window, cx)));
        talk_tick(cx);
        let_go(cx);
        assert_eq!((phase(), talk_strip(&view, cx), talk_toasts(&view, cx)), (Phase::Idle, None, 0), "{mode:?}, off");
        voice_is_set_up(&view, cx);
        talk_mode(&view, mode, cx);
    }
}

#[test]
fn whatever_keys_and_news_come_in_a_row_the_voice_bar_tells_what_is_so() {
    in_own_process_with_a_silent_voice("voice_random_walk");
}

#[gpui::test]
fn voice_random_walk(cx: &mut gpui::TestAppContext) {
    use crate::voice::shortcut::Mode;
    use crate::voice::{DEFAULT_SHORTCUT, Phase, Update, phase};
    if !running_alone("voice_random_walk") { return; }
    let (view, cx) = open_talk_terminals(cx);
    let mut random = 0x9E37_79B9_7F4A_7C15u64;
    let mut pick = |n: u64| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        random % n
    };
    for mode in [Mode::Toggle, Mode::Hold, Mode::Auto] {
        talk_mode(&view, mode, cx);
        talk_focus(&view, "a", cx);
        let (mut down, mut active, mut starts) = (false, true, 0);
        let mut trail = Vec::new();
        for _ in 0..600 {
            let (before, again) = (phase(), talk_again(&view, cx));
            let what = ["press", "press", "press", "let go", "let go", "modifier first", "escape", "enter", "words", "words", "fails", "leave", "come back", "a", "b", "wait"][pick(16) as usize];
            match what {
                "press" if !down && active => {
                    cx.simulate_keystrokes(DEFAULT_SHORTCUT);
                    talk_held(&view, pick(2) == 0, cx);
                    down = true;
                }
                "let go" if down => {
                    talk_key_up("m", cx);
                    cx.simulate_modifiers_change(gpui::Modifiers::default());
                    down = false;
                }
                "modifier first" if down => {
                    cx.simulate_modifiers_change(gpui::Modifiers { shift: true, ..Default::default() });
                    talk_key_up("m", cx);
                    down = false;
                }
                "escape" | "enter" if active => {
                    if down {
                        talk_with_modifiers(what, cx);
                    } else {
                        cx.simulate_keystrokes(what);
                        talk_enter_up(cx);
                    }
                }
                "words" if before == Phase::Finishing => {
                    crate::voice::cancel();
                    talk_feed(&view, Update::Text("words".into()), cx);
                }
                "fails" if before != Phase::Idle => {
                    crate::voice::cancel();
                    talk_feed(&view, Update::Failed { reason: "It failed".into(), text: String::new() }, cx);
                }
                "leave" if active && pick(3) == 0 => {
                    cx.deactivate_window();
                    active = false;
                }
                "come back" if !active => {
                    cx.update(|window, _| window.activate_window());
                    cx.run_until_parked();
                    active = true;
                }
                "a" | "b" => talk_focus(&view, what, cx),
                "wait" => talk_later(pick(1000), cx),
                _ => continue,
            }
            trail.push(what);
            let why = format!("{mode:?}: {:?}", &trail[trail.len().saturating_sub(12)..]);
            let now = phase();
            if before != Phase::Listening && now == Phase::Listening {
                starts += 1;
                assert!((what == "press" && before == Phase::Idle) || (again && matches!(what, "words" | "fails")), "{why}: it starts by itself");
            }
            let toasts = talk_toasts(&view, cx);
            // Where voice does not take it, Enter with the modifiers is pane.zoom on macOS, which has its own toast.
            if !(cfg!(target_os = "macos") && what == "enter" && down) {
                assert_eq!(toasts, usize::from(what == "fails"), "{why}: toasts");
            }
            assert_eq!(view.read_with(cx, |this, _| this.talk.keys.remembers()), talk_again(&view, cx), "{why}: what the bar says of the next");
            assert!(!talk_again(&view, cx) || now == Phase::Finishing, "{why}: {now:?}");
            assert_eq!(talk_strip(&view, cx).is_some(), now != Phase::Idle, "{why}: {now:?}, the bar");
            assert!(active || now != Phase::Listening, "{why}: listens without the window");
            if !down {
                assert!(view.read_with(cx, |this, _| this.talk.held.is_none() && this.talk.keys.held_in().is_none()), "{why}: still held");
                assert!(mode != Mode::Hold || (now != Phase::Listening && !talk_again(&view, cx)), "{why}: records with the keys up");
            }
            if mode == Mode::Toggle && matches!(what, "let go" | "modifier first") {
                assert_eq!((now, talk_again(&view, cx)), (before, again), "{why}: a release changed something");
            }
        }
        assert!(starts > 20, "{mode:?}: only {starts} recordings");
        // Clean for the next mode.
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        talk_key_up("m", cx);
        crate::voice::cancel();
        talk_tick(cx);
        talk_toasts(&view, cx);
    }
}
