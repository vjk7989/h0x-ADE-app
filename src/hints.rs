//! Hints: the links, paths and commit ids on a terminal's screen, each with a few letters to type.

use crate::links;
use crate::vt::{Line, Spans, Spot};
use std::collections::HashMap;
use std::ops::Range;

/// Home row first.
const LETTERS: &str = "asdfghjklqwertyuiopzxcvbnm";
const MOST: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Link,
    Path,
    Commit,
}

#[derive(Debug, PartialEq)]
pub struct Hint {
    pub label: String,
    /// What is copied.
    pub text: String,
    /// What the screen says, where that differs (a link marked with OSC 8).
    pub shown: Option<String>,
    pub kind: Kind,
    /// Each place it shows: (viewport row, first column, last column) per row.
    pub places: Vec<Spans>,
}

/// The hints of `lines`, nearest to `cursor` (row, column) first.
pub fn scan(lines: &[Line], cursor: (u16, u16)) -> Vec<Hint> {
    let mut hints: Vec<Hint> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (text, visible, place) in found(lines) {
        let at = *seen.entry(text.to_owned()).or_insert_with(|| {
            hints.push(Hint { label: String::new(), text: text.to_owned(), shown: None, kind: kind(text), places: Vec::new() });
            hints.len() - 1
        });
        // One place that says something else is enough, wherever the address also stands plainly.
        if visible != text {
            hints[at].shown.get_or_insert_with(|| visible.to_owned());
        }
        hints[at].places.push(place);
    }
    hints.sort_by_cached_key(|h| h.places.iter().flatten().map(|&span| distance(span, cursor)).min());
    hints.truncate(MOST);
    let labels = labels(hints.len());
    for (hint, label) in hints.iter_mut().zip(labels) {
        hint.label = label;
    }
    hints
}

/// Every place in `lines` to label, in screen order: what is copied, what shows, and where.
fn found<'a>(lines: impl IntoIterator<Item = &'a Line>) -> impl Iterator<Item = (&'a str, &'a str, Spans)> {
    lines.into_iter().flat_map(|line| {
        matches(line).into_iter().filter_map(move |(range, uri)| {
            let visible = &line.text[range.clone()];
            let text = uri.unwrap_or(visible);
            let plain = !text.chars().any(|c| c.is_control() || links::hidden(c));
            plain.then(|| (text, visible, spans(&line.spots, &range)))
        })
    })
}

/// Drops each place whose text has left it, and each hint with no place left. Labels stay.
pub fn keep_present(hints: &mut Vec<Hint>, lines: &[Line]) {
    // A printing program has this run every drawn frame: a line with no marked link and none
    // of the texts is not searched.
    let may_hold = |line: &&Line| line.spots.iter().any(|s| s.uri.is_some()) || hints.iter().any(|h| line.text.contains(&h.text));
    let now: Vec<_> = found(lines.iter().filter(may_hold)).collect();
    hints.retain_mut(|hint| {
        hint.places.retain(|place| now.iter().any(|(text, _, at)| *text == hint.text && at == place));
        hint.shown = now.iter().find(|(text, visible, at)| *text == hint.text && *visible != hint.text && hint.places.contains(at)).map(|(_, visible, _)| (*visible).to_owned());
        !hint.places.is_empty()
    });
}

/// Whether Shift may open a hint at all. A commit id names nothing to open, and from a pane
/// on another machine only a link that is no `file:` one does: its files are not here.
pub fn may_open(kind: Kind, text: &str, remote: bool) -> bool {
    match kind {
        Kind::Commit => false,
        Kind::Path => !remote,
        Kind::Link => !remote || !text.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("file:")),
    }
}

/// What a typed letter does.
#[derive(Debug, PartialEq)]
pub enum Typed {
    /// The hint at this index is chosen.
    Copy(usize),
    /// The first of two letters.
    More(char),
    Close,
}

/// `letter` typed after `first`, in either case.
pub fn type_letter(hints: &[Hint], first: Option<char>, letter: char) -> Typed {
    let letter = letter.to_ascii_lowercase();
    let typed: String = first.into_iter().chain([letter]).collect();
    match hints.iter().position(|h| h.label == typed) {
        Some(at) => Typed::Copy(at),
        None if first.is_none() && hints.iter().any(|h| h.label.starts_with(letter)) => Typed::More(letter),
        None => Typed::Close,
    }
}

/// The byte ranges of a line to hint, each with its OSC 8 address if it is marked with one.
/// A marked run beats what the text of its cells says.
fn matches(line: &Line) -> Vec<(Range<usize>, Option<&str>)> {
    let mut found = Vec::new();
    let mut i = 0;
    for run in line.spots.chunk_by(|a, b| a.uri == b.uri) {
        let start = run[0].byte;
        i += run.len();
        if let Some(uri) = run[0].uri.as_deref() {
            let end = line.spots.get(i).map_or(line.text.trim_end_matches('\0').len(), |s| s.byte);
            found.push((start..end, Some(uri)));
        }
    }
    let marked = found.len();
    // A word the view cuts off would be copied wrong.
    let text = line.text.as_str();
    let head = if text.starts_with('\0') { text.find(' ').unwrap_or(text.len()) } else { 0 };
    let tail = if text.ends_with('\0') { text.rfind(' ').map_or(0, |i| i + 1) } else { text.len() };
    for range in links::all(text) {
        if range.start >= head && range.end <= tail && found[..marked].iter().all(|(m, _)| range.end <= m.start || m.end <= range.start) {
            found.push((range, None));
        }
    }
    found
}

fn kind(text: &str) -> Kind {
    // A drive letter is not a scheme, nor is the name in `a.rs:12`.
    let scheme = text.split_once(':').is_some_and(|(s, rest)| {
        s.len() > 1
            && s.starts_with(|c: char| c.is_ascii_alphabetic())
            && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
            && (!s.contains('.') || rest.starts_with("//"))
    });
    if scheme {
        Kind::Link
    } else if text.bytes().all(|b| b.is_ascii_hexdigit()) {
        Kind::Commit
    } else {
        Kind::Path
    }
}

/// The cells of the characters in `range`, one span per row.
fn spans(spots: &[Spot], range: &Range<usize>) -> Spans {
    let mut spans = Spans::new();
    for s in spots.iter().filter(|s| range.contains(&s.byte)) {
        let (row, end) = (s.y as u16, s.x + s.width - 1);
        match spans.last_mut() {
            Some(last) if last.0 == row => last.2 = end,
            _ => spans.push((row, s.x, end)),
        }
    }
    spans
}

/// Rows away, then columns away.
fn distance((row, first, last): (u16, u16, u16), (at_row, at_col): (u16, u16)) -> (u16, u16) {
    (row.abs_diff(at_row), first.saturating_sub(at_col).max(at_col.saturating_sub(last)))
}

/// `n` labels, none the start of another, the shortest first. Past one per letter,
/// the last letters begin two-letter labels, as few of them as will do.
fn labels(n: usize) -> Vec<String> {
    let letters = LETTERS.len();
    let prefixes = n.saturating_sub(letters).div_ceil(letters - 1);
    let (single, first) = LETTERS.split_at(letters - prefixes);
    let pairs = first.chars().flat_map(|a| LETTERS.chars().map(move |b| format!("{a}{b}")));
    single.chars().map(String::from).chain(pairs).take(n).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vt::Vt;

    fn hints(cols: u16, rows: u16, output: &str, cursor: (u16, u16)) -> Vec<Hint> {
        let mut vt = Vt::new(cols, rows);
        vt.write(output.as_bytes());
        scan(&vt.visible_lines(), cursor)
    }

    #[test]
    fn links_paths_and_commit_ids_are_found_nearest_first() {
        let found = hints(80, 5, "see https://example.com/a.\r\nat src/main.rs:12, in 1a2b3c4d", (1, 0));
        let got: Vec<_> = found.iter().map(|h| (h.label.as_str(), h.text.as_str(), h.kind)).collect();
        assert_eq!(got, [("a", "src/main.rs:12", Kind::Path), ("s", "1a2b3c4d", Kind::Commit), ("d", "https://example.com/a", Kind::Link)]);
    }

    #[test]
    fn a_text_keeps_one_label_at_all_its_places_across_wrapped_rows() {
        let found = hints(10, 4, "src/abcdefgh.rs\r\nsrc/abcdefgh.rs", (0, 0));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].places, [vec![(0, 0, 9), (1, 0, 4)], vec![(2, 0, 9), (3, 0, 4)]]);
    }

    #[test]
    fn a_marked_link_copies_its_address() {
        let found = hints(40, 2, "\x1b]8;;https://example.com/\x1b\\a/b.rs\x1b]8;;\x1b\\", (0, 0));
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].text.as_str(), found[0].shown.as_deref()), ("https://example.com/", Some("a/b.rs")));
    }

    #[test]
    fn labels_are_short_and_none_starts_another() {
        for n in [0, 1, 26, 27, 200] {
            let labels = labels(n);
            assert_eq!(labels.len(), n);
            for (i, a) in labels.iter().enumerate() {
                assert!(labels.iter().enumerate().all(|(j, b)| i == j || !b.starts_with(a.as_str())), "{n}: {a}");
            }
        }
        assert!(labels(26).iter().all(|l| l.len() == 1));
        assert_eq!(labels(27).iter().filter(|l| l.len() == 1).count(), 25);
    }

    #[test]
    fn an_empty_screen_has_no_hints() {
        assert_eq!(scan(&[], (0, 0)), [] as [Hint; 0]);
        assert_eq!(hints(10, 3, "", (0, 0)), [] as [Hint; 0]);
        assert_eq!(hints(40, 3, "nothing to see in main.rs, 12345678", (0, 0)), [] as [Hint; 0]);
    }

    #[test]
    fn at_most_200_texts_are_kept_and_the_nearest_get_the_shortest_labels() {
        for n in [1u16, 26, 27, 200, 201] {
            let output: Vec<_> = (0..n).map(|i| format!("src/{i}.rs")).collect();
            let found = hints(20, 250, &output.join("\r\n"), (n - 1, 0));
            let nearest: Vec<_> = output.iter().rev().take(200).map(String::as_str).collect();
            assert_eq!(found.iter().map(|h| h.text.as_str()).collect::<Vec<_>>(), nearest, "{n}");
            assert_eq!(found[0].label, "a", "{n}");
            assert!(found.is_sorted_by_key(|h| h.label.len()), "{n}");
        }
    }

    #[test]
    fn a_text_is_as_near_as_its_nearest_place_and_rows_count_before_columns() {
        let texts = |output, cursor| hints(40, 5, output, cursor).into_iter().map(|h| h.text).collect::<Vec<_>>();
        assert_eq!(texts("src/a.rs\r\nsrc/b.rs\r\n\r\nsrc/a.rs", (3, 0)), ["src/a.rs", "src/b.rs"]);
        assert_eq!(texts("src/a.rs src/b.rs src/c.rs", (0, 10)), ["src/b.rs", "src/a.rs", "src/c.rs"]);
        assert_eq!(texts("src/a.rs\r\n                    src/b.rs", (1, 0)), ["src/b.rs", "src/a.rs"]);
    }

    #[test]
    fn places_count_wide_characters_as_two_cells() {
        for (output, text, places) in [
            ("\u{65e5}\u{672c}https://a.b/c", "https://a.b/c", vec![(0, 4, 16)]),
            ("\u{1f600} src/a.rs", "src/a.rs", vec![(0, 3, 10)]),
            ("src/\u{65e5}\u{672c}.rs ok", "src/\u{65e5}\u{672c}.rs", vec![(0, 0, 10)]),
        ] {
            let found = hints(40, 2, output, (0, 0));
            assert_eq!(found.len(), 1, "{output}");
            assert_eq!((found[0].text.as_str(), &found[0].places), (text, &vec![places]));
        }
        // One cell is left on the first row, too few for the wide character.
        let found = hints(10, 3, "src/abcde\u{65e5}.rs", (0, 0));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].text, "src/abcde\u{65e5}.rs");
        assert_eq!(found[0].places, [vec![(0, 0, 8), (1, 0, 4)]]);
    }

    #[test]
    fn rows_that_end_at_the_last_column_join_only_where_the_terminal_wrapped() {
        let texts = |output| hints(10, 3, output, (0, 0)).into_iter().map(|h| h.text).collect::<Vec<_>>();
        assert_eq!(texts("src/abc.rs\r\nx/y.rs"), ["src/abc.rs", "x/y.rs"]);
        assert_eq!(texts("src/abc.rsx/y.rs"), ["src/abc.rsx/y.rs"]);
    }

    #[test]
    fn a_marked_link_across_wrapped_rows_is_one_place() {
        let found = hints(10, 3, "\x1b]8;;https://a.b/\x1b\\link text wraps\x1b]8;;\x1b\\ end", (0, 0));
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].text.as_str(), found[0].shown.as_deref(), found[0].kind), ("https://a.b/", Some("link text wraps"), Kind::Link));
        assert_eq!(found[0].places, [vec![(0, 0, 9), (1, 0, 4)]]);
    }

    #[test]
    fn a_marked_link_that_shows_its_address_shares_the_label_of_the_plain_one() {
        let found = hints(40, 2, "https://a.b/\r\n\x1b]8;;https://a.b/\x1b\\https://a.b/\x1b]8;;\x1b\\", (0, 0));
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].shown.as_deref(), found[0].places.len()), (None, 2));
    }

    // Only `shown` makes Shift ask first: a plain copy of the address must not take that away.
    #[test]
    fn a_marked_link_with_another_text_says_so_also_when_its_address_stands_plainly_elsewhere() {
        let marked = "\x1b]8;;https://a.b/\x1b\\my bank\x1b]8;;\x1b\\";
        for output in [format!("{marked}\r\nhttps://a.b/"), format!("https://a.b/\r\n{marked}")] {
            let row = if output.starts_with('h') { 1 } else { 0 };
            let found = hints(40, 2, &output, (0, 0));
            let hint = found.iter().find(|h| h.places.iter().any(|p| p[0].0 == row)).expect("the marked link has a label");
            assert_eq!((hint.text.as_str(), hint.shown.as_deref()), ("https://a.b/", Some("my bank")), "marked in row {row}");
        }
    }

    #[test]
    fn a_cut_off_marked_link_takes_nothing_with_it() {
        let found = hints(40, 3, "src/a.rs\r\n\x1b]8;;https://exam", (0, 0));
        assert_eq!(found.iter().map(|h| h.text.as_str()).collect::<Vec<_>>(), ["src/a.rs"]);
        // Never closed: only the cells written since are marked.
        let found = hints(40, 3, "src/a.rs\r\n\x1b]8;;https://a.b/\x1b\\docs", (0, 0));
        assert_eq!(found.iter().map(|h| h.text.as_str()).collect::<Vec<_>>(), ["src/a.rs", "https://a.b/"]);
        assert_eq!(found[1].places, [vec![(1, 0, 3)]]);
    }

    #[test]
    fn a_marked_address_with_control_or_hidden_characters_is_left_out() {
        for (c, found) in [('/', 1), ('\n', 0), ('\x1b', 0), ('\u{85}', 0), ('\u{200b}', 0), ('\u{202e}', 0), ('\u{2066}', 0), ('\u{feff}', 0)] {
            let uri = Some(format!("https://a.b/{c}x"));
            let text = "src/a.rs".to_owned();
            let spots = (0..text.len()).map(|i| Spot { y: 0, x: i as u16, width: 1, byte: i, uri: uri.clone(), blank: false }).collect();
            assert_eq!(scan(&[Line { text, spots }], (0, 0)).len(), found, "{c:?}");
        }
        assert_eq!(hints(40, 2, "\x1b]8;;https://a.b/\u{202e}x\x1b\\src/a.rs\x1b]8;;\x1b\\", (0, 0)), [] as [Hint; 0]);
    }

    #[test]
    fn concealed_text_is_never_hinted() {
        let found = hints(40, 3, "\x1b[8msrc/a.rs\x1b[0m\r\nsrc/b.rs", (0, 0));
        assert_eq!(found.iter().map(|h| h.text.as_str()).collect::<Vec<_>>(), ["src/b.rs"]);
    }

    #[test]
    fn a_scrolled_back_screen_gives_the_places_in_view() {
        let mut vt = Vt::new(20, 5);
        for i in 1..=50 {
            vt.write(format!("src/{i:04}.rs\r\n").as_bytes());
        }
        vt.scroll_to_top();
        let found = scan(&vt.visible_lines(), (4, 0));
        assert_eq!(found.len(), 5);
        assert_eq!((found[0].text.as_str(), &found[0].places), ("src/0005.rs", &vec![vec![(4, 0, 10)]]));
        assert_eq!((found[4].text.as_str(), &found[4].places), ("src/0001.rs", &vec![vec![(0, 0, 10)]]));
    }

    #[test]
    fn a_drive_or_line_number_does_not_make_a_path_a_link() {
        for text in [r"C:\x\y.rs:12", "C:/x/y.rs", r"\\server\share\x", r"src\a.rs:1:2", "src/a.rs:12", "/usr/bin"] {
            assert_eq!(kind(text), Kind::Path, "{text}");
        }
        for text in ["https://a.b", "HTTPS://A.B", "mailto:a@b.c", "file:///C:/x", "vscode://file/x", "ssh:host"] {
            assert_eq!(kind(text), Kind::Link, "{text}");
        }
        assert_eq!(kind("1A2b3c4"), Kind::Commit);
    }

    #[test]
    fn typing_completes_a_label_or_waits_for_the_second_letter_or_closes() {
        let found: Vec<Hint> = labels(27).into_iter().map(|label| Hint { label, text: String::new(), shown: None, kind: Kind::Path, places: Vec::new() }).collect();
        assert_eq!(type_letter(&found, None, 'A'), Typed::Copy(0));
        assert_eq!(type_letter(&found, None, 'm'), Typed::More('m'));
        assert_eq!(type_letter(&found, Some('m'), 'S'), Typed::Copy(26));
        assert_eq!(type_letter(&found, Some('m'), '1'), Typed::Close);
        assert_eq!(type_letter(&[], None, 'a'), Typed::Close);
    }

    #[test]
    fn places_whose_text_is_gone_are_dropped_and_labels_stay() {
        let mut vt = Vt::new(40, 3);
        vt.write(b"a/b.rs\r\nc/d.rs\r\na/b.rs");
        let mut found = scan(&vt.visible_lines(), (0, 0));
        vt.write(b"\x1b[1;1Hx/y.rs\x1b[2;1H\x1b[2K");
        keep_present(&mut found, &vt.visible_lines());
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].label.as_str(), found[0].text.as_str()), ("a", "a/b.rs"));
        assert_eq!(found[0].places, [vec![(2, 0, 5)]]);
    }

    #[test]
    fn a_hint_stops_asking_first_once_only_the_plain_address_is_left() {
        let marked = "\x1b]8;;https://a.b/\x1b\\my bank\x1b]8;;\x1b\\";
        let mut vt = Vt::new(40, 3);
        vt.write(format!("https://a.b/\r\n{marked}\r\n{marked}").as_bytes());
        let mut found = scan(&vt.visible_lines(), (0, 0));
        // The first marked place goes, the second still counts; then that one goes too.
        for (gone, shown, places) in [("", Some("my bank"), 3), ("\x1b[2;1H\x1b[2K", Some("my bank"), 2), ("\x1b[3;1H\x1b[2K", None, 1)] {
            vt.write(gone.as_bytes());
            keep_present(&mut found, &vt.visible_lines());
            assert_eq!(found.len(), 1, "{gone:?}");
            assert_eq!((found[0].text.as_str(), found[0].shown.as_deref(), found[0].places.len()), ("https://a.b/", shown, places), "{gone:?}");
        }
    }

    #[test]
    fn a_match_cut_by_the_edge_of_the_view_is_left_out() {
        // Rows: "see src/ab" "cd.rs x/y." "rs and a/b" ".rs".
        let mut vt = Vt::new(10, 2);
        vt.write(b"see src/abcd.rs x/y.rs and a/b.rs");
        let texts = |vt: &Vt| scan(&vt.visible_lines(), (0, 0)).into_iter().map(|h| h.text).collect::<Vec<_>>();
        // The bottom rows hold the end of "a/b.rs" and the tail of "x/y.rs".
        assert_eq!(texts(&vt), ["a/b.rs"]);
        vt.scroll_to_top();
        assert_eq!(texts(&vt), ["src/abcd.rs"]);
        vt.scroll_viewport(1);
        assert_eq!(texts(&vt), ["x/y.rs"]);
    }

    #[test]
    fn a_marked_link_cut_by_the_edge_of_the_view_keeps_its_address() {
        let mut vt = Vt::new(10, 1);
        vt.write(b"\x1b]8;;https://a.b/\x1b\\a link that wraps\x1b]8;;\x1b\\");
        let found = scan(&vt.visible_lines(), (0, 0));
        assert_eq!((found[0].text.as_str(), found[0].shown.as_deref()), ("https://a.b/", Some("t wraps")));
    }

    #[test]
    fn a_commit_id_is_never_opened() {
        assert!(!may_open(Kind::Commit, "1a2b3c4d", false));
        assert!(!may_open(Kind::Commit, "1a2b3c4d", true));
    }

    #[test]
    fn a_remote_pane_opens_web_links_and_no_files() {
        assert!(may_open(Kind::Path, "src/a.rs", false));
        assert!(!may_open(Kind::Path, "src/a.rs", true));
        assert!(may_open(Kind::Link, "https://a.b/", true));
        assert!(may_open(Kind::Link, "file:///a/b.rs", false));
        assert!(!may_open(Kind::Link, "FILE:///a/b.rs", true));
    }
}
