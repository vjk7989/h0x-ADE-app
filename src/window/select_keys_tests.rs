
// Shift+arrows that select, and the copy key after them, in a real window on the test clock.

/// A focused terminal with the Windows and Linux keys, on any system.
struct Selecting<'a> {
    view: gpui::Entity<super::AppWindow>,
    term: gpui::Entity<crate::terminal::TerminalView>,
    cx: &'a mut gpui::VisualTestContext,
    keys: &'static str,
}

const CLIPBOARD_BEFORE: &str = "before";

impl<'a> Selecting<'a> {
    fn open(cx: &'a mut gpui::TestAppContext) -> Self {
        let (view, cx) = open_window(cx, "unused", "", serde_json::json!({ "id": "root", "type": "block", "content": { "tab": "active" } }));
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.model.add_space("sp1", "", "/tmp", crate::model::Tab::new("tb1", "", "p1", "t1"));
            this.sync(window, cx);
        }));
        let term = view.update(cx, |this, _| this.terms["p1"].view.clone());
        term.update(cx, |t, _| t.plug_in());
        let mut it = Selecting { view, term, cx, keys: include_str!("../../defaults/keys.json") };
        it.draw();
        it.cx.run_until_parked();
        it.cx.update(|window, _| window.activate_window());
        it.focus(&it.term.clone());
        it
    }

    fn focus(&mut self, term: &gpui::Entity<crate::terminal::TerminalView>) {
        self.cx.update(|window, cx| {
            let focus = term.read(cx).focus_handle().clone();
            focus.focus(window, cx);
        });
        self.cx.run_until_parked();
    }

    fn draw(&mut self) {
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn print(&mut self, output: &str) {
        self.term.update(self.cx, |t, cx| t.printed(output, cx));
        self.draw();
    }

    /// A new screen with nothing selected, nothing sent and the clipboard as `CLIPBOARD_BEFORE`.
    fn screen(&mut self, output: &str) {
        self.after(300);
        self.print(&format!("\x1bc{output}"));
        self.after(300);
        self.install_keys();
        self.cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(CLIPBOARD_BEFORE.into())));
        self.sent();
    }

    /// The window reads this system's own keys again every few seconds of the clock.
    fn install_keys(&mut self) {
        self.cx.update(|_, cx| crate::keys::install(crate::keys::parse(self.keys).unwrap(), cx));
    }

    fn sent(&mut self) -> String {
        String::from_utf8(self.term.update(self.cx, |t, _| std::mem::take(&mut *t.sent.borrow_mut())).concat()).unwrap()
    }

    fn press(&mut self, keys: &str) -> String {
        self.cx.simulate_keystrokes(keys);
        self.sent()
    }

    /// The key still down, as Windows, macOS and Wayland tell it.
    fn repeat(&mut self, key: &str) -> String {
        self.cx.simulate_event(gpui::KeyDownEvent { keystroke: gpui::Keystroke::parse(key).unwrap(), is_held: true, prefer_character_input: false });
        self.sent()
    }

    fn after(&mut self, ms: u64) {
        self.cx.executor().advance_clock(std::time::Duration::from_millis(ms));
        self.cx.run_until_parked();
    }

    fn selected(&mut self) -> Option<String> {
        self.term.read_with(self.cx, |t, _| t.selected())
    }

    fn clipboard(&mut self) -> String {
        self.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())).unwrap()
    }

    fn waits(&mut self) -> bool {
        self.term.read_with(self.cx, |t, _| t.copy_waits())
    }
}

/// `$name` runs `$body` with a `Selecting`, in a process of its own.
macro_rules! select_test {
    ($test:ident, $name:ident, |$t:ident| $body:block) => {
        #[test]
        fn $test() {
            in_own_process(stringify!($name));
        }

        #[gpui::test]
        fn $name(cx: &mut gpui::TestAppContext) {
            if running_alone(stringify!($name)) {
                #[allow(unused_mut)]
                let mut $t = Selecting::open(cx);
                $body
            }
        }
    };
}

select_test!(a_copy_key_soon_after_a_select_key_never_interrupts_wherever_the_cursor_went, copy_after_stray, |t| {
    let mut wrong = Vec::new();
    for (what, screen, keys, answer) in [
        ("no answer", "$ hello", "shift-left", ""),
        ("nothing typed yet", "", "shift-left", ""),
        ("the start of a wrapped line, so the cursor goes one row up", "$ hello\r\nworld\x1b[2;1H", "shift-left", "\x1b[1;7H"),
        ("the end of a wrapped line, so the cursor goes one row down", "$ hello\r\nworld\x1b[1;7H", "shift-right", "\x1b[2;1H"),
        ("a row written above pushes the typed row down", "agent\r\n> hello", "shift-left", "\x1b[2;1H\x1b[Kworking\r\n> hello\x1b[D"),
        ("the letter typed just before shows only now", "> hell", "o shift-left", "o\x1b[D"),
        ("a clock on the typed row ticks", "> hello      12:00\x1b[1;8H", "shift-left", "\x1b[1;14H12:01\x1b[1;7H"),
        ("the program clears the screen and draws it again", "$ hello", "shift-left", "\x1b[2J\x1b[H$ hello\x1b[D"),
        ("a full-screen program opens", "$ hello", "shift-left", "\x1b[?1049h\x1b[2J\x1b[5;5H"),
    ] {
        // The answer takes 55 ms; the copy key comes this long after it, inside the 250 ms and after them.
        for gap in [0, 39, 41, 150, 194, 196, 1000] {
            t.screen(screen);
            t.press(keys);
            t.after(55);
            t.print(answer);
            t.after(gap);
            t.install_keys();
            let first = t.press("ctrl-c");
            t.after(300);
            let later = t.sent();
            if !(first.is_empty() && later.is_empty()) {
                wrong.push(format!("{what}, {gap} ms after the answer: {first:?} {later:?} reached the program"));
            }
            // Only one is taken: the program can always be stopped.
            assert_eq!(t.press("ctrl-c"), "\x03", "{what}, {gap} ms, second press");
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    // The wait ends when the 250 ms do; one press is taken before and after that, the next is not.
    t.screen("");
    t.press("shift-left");
    t.after(249);
    assert_eq!(t.press("ctrl-c"), "");
    assert!(t.waits(), "1 ms left");
    t.after(1);
    assert_eq!((t.waits(), t.clipboard().as_str(), t.sent().as_str()), (false, CLIPBOARD_BEFORE, ""));
    assert_eq!(t.press("ctrl-c"), "\x03");
    t.press("shift-left");
    t.after(250);
    assert_eq!((t.press("ctrl-c").as_str(), t.waits()), ("", false));
    assert_eq!(t.press("ctrl-c"), "\x03");
});

select_test!(a_held_copy_key_copies_once_and_its_repeats_do_not_interrupt, copy_held_down, |t| {
    t.screen("$ hello");
    // A held select key is one arrow a repeat.
    assert_eq!(t.press("shift-left"), "\x1b[D");
    assert_eq!((t.repeat("shift-left"), t.repeat("shift-left")), ("\x1b[D".into(), "\x1b[D".into()));
    t.print("\x1b[3D");
    assert_eq!(t.press("ctrl-c"), "");
    assert_eq!(t.clipboard(), "llo");
    t.after(500);
    let repeats: Vec<_> = (0..3).map(|_| t.repeat("ctrl-c")).collect();
    assert_eq!(repeats.concat(), "", "the same press, still down");
    assert_eq!(t.press("ctrl-c"), "\x03", "a new press");
});

select_test!(a_taken_press_that_found_nothing_says_so_and_its_repeats_do_not_interrupt, copy_found_nothing, |t| {
    t.screen("");
    let chip = |t: &mut Selecting| t.term.read_with(t.cx, |t, _| t.chip().map(str::to_owned));
    assert_eq!(chip(&mut t), None);
    t.press("shift-left");
    t.after(60_000);
    t.install_keys();
    assert_eq!(t.press("ctrl-c"), "", "a minute later");
    let says = if cfg!(target_os = "macos") { "Nothing copied" } else { "Nothing copied. Press Ctrl+C again to stop the program." };
    assert_eq!((chip(&mut t).as_deref(), t.clipboard().as_str()), (Some(says), CLIPBOARD_BEFORE));
    assert_eq!((t.repeat("ctrl-c"), t.repeat("ctrl-c")), (String::new(), String::new()), "still down");
    // A new press is the program's, and so are its repeats.
    assert_eq!((t.press("ctrl-c"), t.repeat("ctrl-c")), ("\x03".into(), "\x03".into()));

    // Held down through the wait and past its end.
    t.screen("$ hello");
    t.press("shift-left ctrl-c");
    assert_eq!(t.repeat("ctrl-c"), "");
    t.after(251);
    assert_eq!((t.waits(), t.repeat("ctrl-c").as_str()), (false, ""));
    assert_eq!(t.press("ctrl-c"), "\x03");
});

select_test!(a_second_select_and_copy_during_the_wait_does_not_interrupt, copy_twice_in_a_wait, |t| {
    t.screen("$ hello");
    t.press("shift-left ctrl-c shift-left ctrl-c");
    t.after(200);
    t.print("\x1b[D");
    t.after(200);
    t.print("\x1b[D");
    t.after(300);
    let sent = t.sent();
    assert!(!sent.contains('\x03'), "a copy key right after a select key: {sent:?}");
});

select_test!(an_answer_in_parts_copies_all_of_it_where_one_press_covers_several_cells, copy_wide_presses, |t| {
    let mut wrong = Vec::new();
    for (what, line, first, rest, all) in [
        ("an emoji drawn as three", "ab\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", "\x1b[6D", "\x1b[2D", "ab\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}"),
        ("a tab three cells wide", "abcde\t", "\x1b[3D", "\x1b[2D", "de   "),
    ] {
        t.screen(&format!("\x1b[?2027l{line}"));
        t.press("shift-left shift-left shift-left ctrl-c");
        t.after(55);
        t.print(first);
        t.after(5);
        t.print(rest);
        t.after(300);
        let copied = t.clipboard();
        if copied != all {
            wrong.push(format!("{what}: {copied:?}, not {all:?}"));
        }
        assert_eq!(t.sent(), "");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
});

select_test!(a_select_key_pressed_while_a_redraw_is_half_read_keeps_the_selection, select_mid_redraw, |t| {
    let mut wrong = Vec::new();
    for (what, away, back) in [
        ("the cursor away", "\x1b[3;1H", "\x1b[1;6H"),
        ("output held by the program", "\x1b[?2026h\x1b[3;1H", "\x1b[1;6H\x1b[?2026l"),
    ] {
        // Without a key in between it stays: the control.
        for key in [false, true] {
            t.screen("$ hello");
            t.press("shift-left");
            t.print("\x1b[D");
            if !key {
                t.press("shift-left");
            }
            t.print(away);
            if key {
                assert_eq!(t.press("shift-left"), "\x1b[D");
            }
            t.after(10);
            t.print(back);
            let selected = t.selected();
            if selected.as_deref() != Some("lo") {
                wrong.push(format!("{what}, key in between {key}: {selected:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
});

select_test!(keys_typed_during_the_wait_still_reach_the_program_when_hints_open, hints_in_the_wait, |t| {
    t.screen("https://a.example/x hello");
    t.press("shift-left");
    assert_eq!(t.press("ctrl-c a b ctrl-shift-h"), "");
    t.print("\x1b[D");
    t.cx.run_until_parked();
    assert_eq!((t.clipboard().as_str(), t.sent().as_str()), ("o", "ab"), "gone when the hints open");
    assert_eq!(t.press("escape"), "", "the open hints take it");
    t.after(300);
    assert_eq!(t.sent(), "", "nothing twice, no interrupt");
    assert_eq!(t.press("x"), "x", "the hints are closed");
});

select_test!(a_press_or_wheel_the_program_takes_ends_the_selection, mouse_ends_selection, |t| {
    let middle = t.cx.update(|window, _| gpui::point(window.viewport_size().width / 2., window.viewport_size().height / 2.));
    let mut wrong = Vec::new();
    for (what, mode) in [
        ("plain", ""),
        ("mouse taken", "\x1b[?1000h\x1b[?1006h"),
        ("full screen", "\x1b[?1049h\x1b[H"),
        ("full screen, mouse taken", "\x1b[?1049h\x1b[H\x1b[?1000h\x1b[?1006h"),
    ] {
        for wheel in [false, true] {
            t.screen(&format!("{mode}$ hello"));
            t.term.update(t.cx, |t, _| t.claude = true);
            t.press("shift-left");
            t.print("\x1b[D");
            assert_eq!(t.selected().as_deref(), Some("o"), "{what}");
            if wheel {
                let delta = gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(120.)));
                t.cx.simulate_event(gpui::ScrollWheelEvent { position: middle, delta, ..Default::default() });
            } else {
                t.cx.simulate_mouse_down(middle, gpui::MouseButton::Left, gpui::Modifiers::default());
                t.cx.simulate_mouse_up(middle, gpui::MouseButton::Left, gpui::Modifiers::default());
            }
            t.cx.run_until_parked();
            if let Some(still) = t.selected() {
                wrong.push(format!("{what}, {}: {still:?} is still selected", if wheel { "wheel" } else { "press" }));
            }
            // It came between: the copy key is the program's again.
            if t.press("ctrl-c") != "\x03" {
                wrong.push(format!("{what}, {}: the next copy key is taken", if wheel { "wheel" } else { "press" }));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
});

select_test!(any_other_key_or_paste_ends_the_selection, other_keys_end_selection, |t| {
    for key in ["x", "left", "right", "up", "home", "enter", "space", "backspace", "delete", "escape", "tab", "f5", "ctrl-a", "ctrl-left", "ctrl-backspace", "alt-b", "shift-up", "ctrl-shift-v", "shift-insert"] {
        t.screen("$ hello");
        t.press("shift-left shift-left");
        t.print("\x1b[2D");
        assert_eq!(t.selected().as_deref(), Some("lo"), "{key}");
        assert_ne!(t.press(key), "", "{key} is the program's");
        assert_eq!(t.selected(), None, "{key}");
        t.after(300);
        assert_eq!((t.press("ctrl-c").as_str(), t.clipboard().as_str()), ("\x03", CLIPBOARD_BEFORE), "{key}");
    }
    // Rows written above with the cursor put back, whole or in two reads, are no reason to end it.
    for parts in [&["\x1b7\x1b[1;1Hworking\x1b8"][..], &["\x1b7\x1b[1;1Hwork", "ing\x1b8"]] {
        t.screen("agent\r\n\r\n> hello");
        t.press("shift-left shift-left");
        t.print("\x1b[2D");
        parts.iter().for_each(|part| t.print(part));
        t.after(300);
        assert_eq!(t.selected().as_deref(), Some("lo"), "{parts:?}");
    }
});

select_test!(every_copy_key_and_a_slow_answer_to_ten_presses_copy_everything, copy_keys_and_slow_answers, |t| {
    for copy in ["ctrl-c", "ctrl-shift-c", "ctrl-insert"] {
        t.screen("$ hello world ");
        // 30 ms apart; each answer comes 200 ms after its press, three, three and four at once.
        for _ in 0..10 {
            assert_eq!(t.press("shift-left"), "\x1b[D");
            t.after(30);
        }
        assert_eq!(t.press(copy), "");
        for (wait, part) in [(0, "\x1b[3D"), (90, "\x1b[3D"), (90, "\x1b[4D")] {
            t.after(wait);
            assert_eq!(t.clipboard(), CLIPBOARD_BEFORE, "{copy}");
            t.print(part);
        }
        assert_eq!((t.clipboard().as_str(), t.selected(), t.sent().as_str()), ("llo world ", None, ""), "{copy}");
        // Pasted text typed meanwhile is the copy, after what was typed before it.
        t.screen("$ hello");
        t.press("shift-left");
        assert_eq!(t.press(&format!("{copy} a shift-insert b enter")), "");
        t.after(55);
        t.print("\x1b[D");
        assert_eq!(t.sent(), "aob\r", "{copy}");
    }
    // The program's wait over, what was typed goes on without an answer.
    t.screen("$ hello");
    t.press("shift-left ctrl-c a b");
    t.after(251);
    assert_eq!((t.sent().as_str(), t.clipboard().as_str()), ("ab", CLIPBOARD_BEFORE));
});

select_test!(a_select_keys_arrow_is_what_the_plain_arrow_sends_in_every_keyboard_mode, select_in_every_mode, |t| {
    for mode in ["", "\x1b[?1h", "\x1b[>1u", "\x1b[>3u", "\x1b[>8u", "\x1b[>31u", "\x1b[>4;2m", "\x1b[?9001h", "\x1b[?1h\x1b[?9001h"] {
        for (plain, select) in [("left", "shift-left"), ("right", "shift-right")] {
            t.screen(&format!("{mode}hello\x1b[2D"));
            let arrow = t.press(plain);
            assert!(!arrow.is_empty());
            assert_eq!(t.press(select), arrow, "{select} in {mode:?}");
        }
    }
});

select_test!(select_and_copy_keys_set_to_off_give_the_program_its_own_bytes, select_keys_off, |t| {
    for (section, key, bytes) in [("terminal", "shift-left", "\x1b[1;2D"), ("terminal", "shift-right", "\x1b[1;2C"), ("terminal", "ctrl-c", "\x03")] {
        for value in ["off", "on"] {
            let keys = if value == "off" { [(section.to_owned(), [(key.to_owned(), serde_json::json!("off"))].into())].into() } else { Default::default() };
            t.cx.update(|window, cx| t.view.update(cx, |this, cx| this.write_person(|p| p.keys = keys, window, cx)));
            t.screen("hello\x1b[2D");
            t.term.update(t.cx, |t, _| t.drag_over(0, 1));
            let sent = t.press(key);
            assert_eq!(sent == bytes, value == "off", "{key} {value}: {sent:?}");
        }
    }
});

select_test!(a_bound_key_copies_like_the_shipped_one_and_the_palette_leaves_the_highlight, copy_from_elsewhere, |t| {
    t.keys = r#"{"terminal":{"f6":"terminal.select_left","f5":"terminal.copy"}}"#;
    t.screen("$ hello");
    let f5 = t.press("f5");
    assert!(!f5.is_empty(), "nothing selected: the program's key");
    assert_eq!(t.press("f6 f5"), "\x1b[D", "no f5 reaches the program");
    t.print("\x1b[D");
    assert_eq!((t.clipboard().as_str(), t.selected()), ("o", None));
    assert_eq!(t.press("f5"), f5);

    // The command, not a key: before the answer there is nothing, after it the text, still highlighted.
    t.screen("$ hello");
    t.press("f6");
    let palette = |t: &mut Selecting| t.cx.update(|window, cx| t.view.update(cx, |this, cx| this.run_action("terminal.copy", window, cx)));
    palette(&mut t);
    assert_eq!(t.clipboard(), CLIPBOARD_BEFORE);
    t.print("\x1b[D");
    palette(&mut t);
    assert_eq!((t.clipboard().as_str(), t.selected().as_deref(), t.sent().as_str()), ("o", Some("o"), ""));
});

select_test!(the_find_field_keeps_its_keys_and_a_wait_ends_though_it_opens, find_in_the_wait, |t| {
    t.screen("$ hello");
    t.press("shift-left");
    assert_eq!(t.press("ctrl-c a ctrl-shift-f"), "");
    t.print("\x1b[D");
    assert_eq!((t.clipboard().as_str(), t.sent().as_str()), ("o", "a"));
    assert_eq!(t.press("h i shift-left shift-right ctrl-c"), "", "the field is typed into");
    assert_eq!((t.selected(), t.waits()), (None, false));
});

select_test!(a_wait_in_one_pane_leaves_the_others_alone_and_outlives_its_tab_and_program, wait_and_panes, |t| {
    let second = t.cx.update(|window, cx| t.view.update(cx, |this, cx| {
        assert!(this.model.split("p1", crate::layout::Axis::Row, "p2", "t2"));
        this.model.add_tab("sp1", crate::model::Tab::new("tb2", "", "p3", "t3"));
        this.model.select_tab("tb1");
        this.sync(window, cx);
        this.terms["p2"].view.clone()
    }));
    second.update(t.cx, |t, _| t.plug_in());
    t.draw();
    let first = t.term.clone();
    let others = |t: &mut Selecting| String::from_utf8(second.update(t.cx, |v, _| std::mem::take(&mut *v.sent.borrow_mut())).concat()).unwrap();

    t.focus(&first);
    t.screen("$ hello");
    t.press("shift-left ctrl-c");
    t.focus(&second);
    others(&mut t);
    assert_eq!(t.press("x ctrl-c"), "", "not the waiting pane's");
    assert_eq!(others(&mut t), "x\x03", "typed at once in the other pane");
    assert!(t.waits());
    t.print("\x1b[D");
    assert_eq!((t.clipboard().as_str(), t.sent().as_str(), others(&mut t).as_str()), ("o", "", ""));

    // Another tab shows when the answer comes.
    t.focus(&first);
    t.screen("$ hello");
    t.press("shift-left ctrl-c a");
    t.cx.update(|window, cx| t.view.update(cx, |this, cx| {
        this.model.select_tab("tb2");
        this.sync(window, cx);
    }));
    t.print("\x1b[D");
    assert_eq!((t.clipboard().as_str(), t.sent().as_str()), ("o", "a"));
    t.cx.update(|window, cx| t.view.update(cx, |this, cx| {
        this.model.select_tab("tb1");
        this.sync(window, cx);
    }));
    t.draw();

    // The program ends with half the answer given: that half is the copy.
    t.focus(&first);
    t.screen("$ hello");
    t.press("shift-left shift-left ctrl-c");
    t.print("\x1b[D");
    t.term.update(t.cx, |t, cx| t.stopped(cx));
    t.after(300);
    assert_eq!((t.waits(), t.clipboard().as_str(), t.selected()), (false, "o", None));

    // Put to sleep: the wait is over by itself, and nothing is claimed.
    t.term.update(t.cx, |t, _| t.plug_in());
    t.screen("$ hello");
    t.press("shift-left ctrl-c");
    let core = t.view.read_with(t.cx, |this, _| this.core.clone());
    let asleep = crate::terminal::Asleep { name: String::new(), folder: String::new(), comes_back: String::new(), error: None, waking: false };
    t.term.update(t.cx, |t, cx| t.set_asleep(Some(asleep), core, cx));
    t.after(300);
    assert_eq!((t.waits(), t.clipboard().as_str(), t.selected()), (false, CLIPBOARD_BEFORE, None));

    // Closed: its wait goes with it.
    t.focus(&second);
    t.term = second.clone();
    t.screen("$ hello");
    t.press("shift-left ctrl-c");
    let gone = second.downgrade();
    t.term = first;
    drop(second);
    t.cx.update(|window, cx| t.view.update(cx, |this, cx| {
        this.model.remove_pane("p2");
        this.sync(window, cx);
    }));
    t.draw();
    t.after(300);
    assert!(gone.upgrade().is_none(), "nothing keeps the closed pane");
    assert_eq!(t.clipboard(), CLIPBOARD_BEFORE);
});
