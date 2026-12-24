#[test]
fn a_shortcut_held_long_enough_ends_the_recording_and_a_tap_does_not() {
    use super::voice_strip::Held;
    use gpui::Modifiers;
    let since = std::time::Instant::now();
    let held = Held { key: "m".into(), modifiers: Modifiers { control: true, shift: true, ..Default::default() }, since };
    let down = held.modifiers;
    let (soon, late) = (since + std::time::Duration::from_millis(399), since + std::time::Duration::from_millis(400));
    // Still down: nothing, also when another key or one more modifier joins.
    assert_eq!(held.let_go(None, down, late), None);
    assert_eq!(held.let_go(Some("a"), Modifiers { alt: true, ..down }, late), None);
    for (key_up, modifiers) in [(Some("M"), down), (None, Modifiers { shift: false, ..down }), (None, Modifiers::default())] {
        assert_eq!(held.let_go(key_up, modifiers, soon), Some(false));
        assert_eq!(held.let_go(key_up, modifiers, late), Some(true));
    }
}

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
    let live = |address: &str| Some(Strip::Live { address: address.into(), level: 0, committed: String::new(), tentative: String::new() });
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
    let ms = std::time::Duration::from_millis;
    let since = std::time::Instant::now();
    let all = Modifiers { control: true, alt: true, shift: true, platform: true, function: false };
    let held = Held { key: "M".into(), modifiers: all, since };
    for (after, ends) in [(0, false), (399, false), (400, true), (3_600_000, true)] {
        let now = since + ms(after);
        for down in [Modifiers { control: false, ..all }, Modifiers { alt: false, ..all }, Modifiers { shift: false, ..all }, Modifiers { platform: false, ..all }] {
            assert_eq!(held.let_go(None, down, now), Some(ends), "{after} ms, {down:?} still down");
        }
        assert_eq!(held.let_go(Some("m"), all, now), Some(ends));
        for other in ["", "n", "mm", "f13", "escape", "shift"] {
            assert_eq!(held.let_go(Some(other), all, now), None, "{other:?} came up");
        }
        // A function key has no modifiers to lose: others coming and going mean nothing.
        let held = Held { key: "f8".into(), modifiers: Modifiers::default(), since };
        for down in [Modifiers::default(), all] {
            assert_eq!(held.let_go(None, down, now), None);
            assert_eq!(held.let_go(Some("f9"), down, now), None);
            assert_eq!(held.let_go(Some("F8"), down, now), Some(ends));
        }
    }
    // A clock that reads earlier than the press is a tap, not a panic.
    let later = Held { key: "m".into(), modifiers: all, since: since + ms(1000) };
    assert_eq!(later.let_go(Some("m"), all, since), Some(false));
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
        this.write_person(|p| (p.voice.enabled, p.voice.model) = (true, Some(model.id.into())), window, cx);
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
    view.update(cx, |this, _| this.talk.held.as_mut().expect("the shortcut is held").since = since);
}

fn talk_key_up(key: &str, cx: &mut gpui::VisualTestContext) {
    let mut keystroke = gpui::Keystroke::parse(crate::voice::DEFAULT_SHORTCUT).unwrap();
    keystroke.key = key.into();
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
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
            cx.simulate_keystrokes(DEFAULT_SHORTCUT);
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
    for _ in 0..4 {
        cx.simulate_keystrokes(DEFAULT_SHORTCUT);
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
        talk_feed(&view, Update::Partial { committed: "never".into(), tentative: "typed".into() }, cx);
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
    cx.simulate_keystrokes(DEFAULT_SHORTCUT);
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
        this.talk.strip = Some(Strip::Live { address: address.into(), level: 0, committed: String::new(), tentative: String::new() });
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
fn the_voice_strip_fits_a_narrow_window_and_only_its_buttons_take_clicks() {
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
    let live = |text: String| Some(Strip::Live { address: "there/a".into(), level: 3, committed: text, tentative: "and more".into() });
    // `strip`'s own boxes; those of the terminals stay as they were.
    let added = |strip: Option<Strip>, cx: &mut gpui::VisualTestContext| {
        set(None, cx);
        let before = talk_boxes(cx);
        set(strip, cx);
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

    // On the strip but beside its buttons: the terminal underneath gets the click.
    for strip in [live(words(3)), Some(Strip::Kept(words(3)))] {
        talk_focus(&view, "a", cx);
        let at = point(px(630.0), px(900.0 - 50.0));
        assert!(added(strip, cx).iter().any(|b| b.contains(&at)), "the strip is there");
        cx.simulate_click(at, Modifiers::default());
        assert!(focused("b", cx), "the click went through");
        assert!(talk_strip(&view, cx).is_some());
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
