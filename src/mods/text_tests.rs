//! Texts a mod shows with TextView: however deep they nest, the app stays up and the whole text is kept.
use gpui::{AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, Window, div};
use gpui_base::{TextView, TextViewState};
use std::time::{Duration, Instant};

struct Shown(Entity<TextViewState>);
impl Render for Shown {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(TextView::new(&self.0).selectable(true))
    }
}

/// `text` read, drawn, replaced and dropped: what it shows and the source it keeps.
fn shown(cx: &mut TestAppContext, text: &str, html: bool) -> (String, String) {
    let window = cx.add_window(|_, cx| Shown(cx.new(|cx| if html { TextViewState::html(text, cx) } else { TextViewState::markdown(text, cx) })));
    cx.run_until_parked();
    println!("read");
    cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
    println!("drawn");
    let state = window.update(cx, |view, _, _| view.0.clone()).unwrap();
    let out = state.read_with(cx, |state, _| {
        let text = state.rendered_text();
        (text.as_str().to_owned(), text.source().to_owned())
    });
    state.update(cx, |state, cx| state.set_text("over", cx));
    cx.run_until_parked();
    assert_eq!(state.read_with(cx, |state, _| state.rendered_text().as_str().trim_end().to_owned()), "over", "the next text shows");
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    out
}

const CHILD: &str = "H0X_ADE_TEST_TEXT";

/// The test `name` in a process of its own, which may end: `case` tells it what to do.
fn alone(name: &str, case: &str) -> std::process::Command {
    let mut child = crate::spawn::command(std::env::current_exe().unwrap());
    // The stack the app's own thread has.
    child.args(["--exact", &format!("mods::text_tests::{name}"), "--nocapture", "--test-threads=1"]).env(CHILD, case).env("RUST_MIN_STACK", "8388608");
    child
}

/// `n` levels around "deep".
fn nested(kind: &str, n: usize) -> String {
    match kind {
        "quote" => format!("{} deep", ">".repeat(n)),
        "list" => format!("{}deep", "- ".repeat(n)),
        "div" => format!("{}deep{}", "<div>".repeat(n), "</div>".repeat(n)),
        "open div" => format!("{}deep", "<div>".repeat(n)),
        "b" => format!("{}deep{}", "<b>".repeat(n), "</b>".repeat(n)),
        // Emphasis in a link: `***` is a strong in an emphasis.
        "link" => format!("[{0}deep{0}](https://example.com)", "*".repeat(n)),
        _ => unreachable!("{kind}"),
    }
}

#[gpui::test]
fn text_nested_a_hundred_levels_is_formatted_and_one_more_level_is_plain(cx: &mut TestAppContext) {
    if std::env::var(CHILD).is_err() {
        // Half the stack of the window's thread (8 MB), where a text is drawn; a test's own has 2 MB.
        let out = crate::spawn::output_within(alone("text_nested_a_hundred_levels_is_formatted_and_one_more_level_is_plain", "all").env("RUST_MIN_STACK", "4194304"), Duration::from_secs(60), 1 << 16).unwrap();
        let out = out.expect("still busy");
        assert!(out.status.success(), "{} {} {}", out.status, String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        return;
    }
    cx.update(gpui_base::init);
    // The text in it is a level, and so is its paragraph; a list has two for each of its own, and HTML has its page and body.
    for (kind, html, most) in [("quote", false, 98), ("list", false, 49), ("b", false, 98), ("div", true, 97)] {
        // Alone, and after enough other text to be read in the background.
        for before in ["", "word ".repeat(1000).as_str()] {
            let text = |n: usize| if before.is_empty() { nested(kind, n) } else if html { format!("<p>{before}</p>{}", nested(kind, n)) } else { format!("{before}\n\n{}", nested(kind, n)) };
            let marks = ["> ", ">>", "- -", "<b>", "<div>"];
            let (formatted, source) = shown(cx, &text(most), html);
            assert_eq!(source, text(most));
            assert!(formatted.contains("deep") && !marks.iter().any(|m| formatted.contains(m)), "{most} x {kind}, {} bytes before: {formatted:?}", before.len());
            let (plain, source) = shown(cx, &text(most + 1), html);
            assert_eq!(source, text(most + 1));
            assert_eq!(plain.trim_end(), source, "{} x {kind}, {} bytes before", most + 1, before.len());
        }
    }
}

/// Every kind nested `n` levels, each in a process of its own with five seconds: a text must not end the app or hold it.
fn deep(cx: &mut TestAppContext, name: &str, levels: &[usize]) {
    let kinds = [("quote", false), ("b", false), ("div", false), ("div", true), ("open div", true), ("link", false), ("list", false)];
    if let Ok(case) = std::env::var(CHILD) {
        let (at, n) = case.split_once(' ').unwrap();
        let ((kind, html), n) = (kinds[at.parse::<usize>().unwrap()], n.parse().unwrap());
        cx.update(gpui_base::init);
        let text = nested(kind, n);
        let (plain, source) = shown(cx, &text, html);
        assert!(source == text, "{} of {} bytes are kept", source.len(), text.len());
        assert!(plain.contains("deep"), "the text in it is shown");
        return;
    }
    let mut wrong = Vec::new();
    for n in levels {
        for (at, (kind, html)) in kinds.iter().enumerate() {
            let start = Instant::now();
            let out = crate::spawn::output_within(&mut alone(name, &format!("{at} {n}")), Duration::from_secs(5), 1 << 16).unwrap();
            let what = format!("{n} x {kind} as {}, {:?}", if *html { "HTML" } else { "Markdown" }, start.elapsed());
            match out {
                None => {
                    wrong.push(format!("{what}: still busy"));
                    break;
                }
                Some(out) if !out.status.success() => wrong.push(format!("{what}: {} {} {}", out.status, String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))),
                Some(_) => println!("{what}"),
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[gpui::test]
fn a_short_text_of_nothing_but_marks_is_kept_and_shown(cx: &mut TestAppContext) {
    // Under 4 KB, so read at once, before the first drawing.
    deep(cx, "a_short_text_of_nothing_but_marks_is_kept_and_shown", &[101, 580]);
}

#[gpui::test]
fn ten_thousand_nested_levels_are_kept_and_shown(cx: &mut TestAppContext) {
    deep(cx, "ten_thousand_nested_levels_are_kept_and_shown", &[10_000]);
}

#[gpui::test]
fn a_hundred_thousand_nested_levels_are_kept_and_shown(cx: &mut TestAppContext) {
    deep(cx, "a_hundred_thousand_nested_levels_are_kept_and_shown", &[100_000]);
}

#[gpui::test]
fn a_long_ordinary_text_is_formatted_as_a_short_one_is(cx: &mut TestAppContext) {
    cx.update(gpui_base::init);
    let part = "# Title\n\nSome **bold** and *slanted* text with [a link](https://example.com), `code` and <b>more</b>.\n\n- one\n  - two\n    - three\n\n> a quote\n> > in a quote\n\n1. first\n2. second\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```rust\nfn main() {}\n```\n\n";
    let (short, source) = shown(cx, part, false);
    assert_eq!(source, part);
    for want in ["Title", "Some bold and slanted text with a link, code and more.", "three", "in a quote", "second", "fn main() {}"] {
        assert!(short.contains(want), "{want}: {short:?}");
    }
    // Far more marks than the reader's own stack holds, none of them deep.
    let (long, source) = shown(cx, &part.repeat(150), false);
    assert_eq!(source, part.repeat(150));
    for line in short.lines().filter(|l| !l.trim().is_empty()) {
        assert_eq!(long.matches(line).count(), 150 * short.matches(line).count(), "{line:?}");
    }
    assert_eq!(long.lines().filter(|l| !l.trim().is_empty()).count(), 150 * short.lines().filter(|l| !l.trim().is_empty()).count());
    // Nothing at all.
    assert_eq!(shown(cx, "", false), (String::new(), String::new()));
}
