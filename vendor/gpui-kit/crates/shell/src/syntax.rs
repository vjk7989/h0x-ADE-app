// HyperOx: built-in pure-Rust syntax highlighting for script editors, adapted from Base's showcase.
use std::{collections::HashMap, ops::Range, sync::LazyLock};

use gpui::{Context, HighlightStyle, SharedString, Window};
use gpui_base::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, Rope,
};
use syntect::{
    parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet},
    util::LinesWithEndings,
};

/// Loading the default syntax definitions deserializes a few megabytes, so share
/// one set across every highlighter instance.
static SYNTAX_SET: LazyLock<SyntaxSet> = LazyLock::new(SyntaxSet::load_defaults_newlines);

/// How much of one line is parsed. Parsing runs on the UI thread and its time
/// grows steeply with a line's length: the rest of a longer line stays plain.
const MAX_LINE_BYTES: usize = 8 * 1024;

/// A small, WASM-compatible example adapter for Base's parser-independent
/// highlighting API. Syntect identifies scopes; the application-owned resolver
/// supplies all colors and font styles.
pub(crate) struct SyntectHighlighter {
    language: SharedString,
    /// Non-overlapping highlights, ordered by start offset.
    highlights: Vec<(Range<usize>, &'static str)>,
    fold_ranges: Vec<FoldRange>,
    /// Scope ids are cheap to compare but expensive to stringify, so remember
    /// the semantic name each one maps to.
    semantic_names: HashMap<Scope, Option<&'static str>>,
}

impl SyntectHighlighter {
    pub(crate) fn new(language: &str) -> Option<Self> {
        find_syntax(language)?;

        Some(Self {
            language: language.to_owned().into(),
            highlights: Vec::new(),
            fold_ranges: Vec::new(),
            semantic_names: HashMap::new(),
        })
    }

    fn push_highlight(&mut self, range: Range<usize>, scopes: &ScopeStack) {
        if range.is_empty() {
            return;
        }

        let name = scopes.scopes.iter().rev().find_map(|scope| {
            *self
                .semantic_names
                .entry(*scope)
                .or_insert_with(|| semantic_name(*scope))
        });
        if let Some(name) = name {
            self.highlights.push((range, name));
        }
    }

    fn reparse(&mut self, text: &str) {
        let syntax = find_syntax(self.language.as_ref())
            .unwrap_or_else(|| SYNTAX_SET.find_syntax_plain_text());
        let mut parser = ParseState::new(syntax);
        let mut scopes = ScopeStack::new();
        let mut offset = 0;
        self.highlights.clear();

        for line in LinesWithEndings::from(text) {
            let head = &line[..line.floor_char_boundary(MAX_LINE_BYTES)];
            if let Ok(operations) = parser.parse_line(head, &SYNTAX_SET) {
                let mut cursor = 0;
                for (index, operation) in operations {
                    self.push_highlight(offset + cursor..offset + index, &scopes);
                    let _ = scopes.apply(&operation);
                    cursor = index;
                }
                self.push_highlight(offset + cursor..offset + head.len(), &scopes);
            }
            // A line cut short leaves the parser mid-line: the next one starts fresh.
            if head.len() < line.len() {
                parser = ParseState::new(syntax);
                scopes = ScopeStack::new();
            }
            offset += line.len();
        }
    }
}

fn find_syntax(language: &str) -> Option<&'static SyntaxReference> {
    SYNTAX_SET
        .find_syntax_by_token(language)
        .or_else(|| SYNTAX_SET.find_syntax_by_extension(language))
}

impl InputHighlighter for SyntectHighlighter {
    fn language(&self) -> SharedString {
        self.language.clone()
    }

    fn update(
        &mut self,
        _edit: Option<InputEdit>,
        text: &Rope,
        folding: bool,
        _window: &mut Window,
        _cx: &mut Context<EditorState>,
    ) {
        // `syntect` has no incremental mode, so the whole document is reparsed.
        // Read the rope once and reuse that string for folding too.
        let text = text.to_string();
        self.reparse(&text);

        self.fold_ranges = if folding {
            brace_fold_ranges(&text)
        } else {
            Vec::new()
        };
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        resolve_styles(&self.highlights, range, resolver)
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        self.fold_ranges.clone()
    }

    fn fold_ranges_for_edit(&self, _: Range<usize>, _: &Rope) -> Vec<FoldRange> {
        self.fold_ranges.clone()
    }
}

/// Turn the highlights overlapping `range` into gap-free style runs.
///
/// `highlights` is ordered and non-overlapping, so the first candidate is found
/// by binary search instead of scanning the whole document on every frame.
fn resolve_styles(
    highlights: &[(Range<usize>, &'static str)],
    range: &Range<usize>,
    resolver: &dyn HighlightStyleResolver,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let first = highlights.partition_point(|(highlight, _)| highlight.end <= range.start);
    let mut runs = Vec::new();
    let mut cursor = range.start;

    for (highlight_range, name) in &highlights[first..] {
        if highlight_range.start >= range.end {
            break;
        }

        let start = highlight_range.start.max(range.start);
        let end = highlight_range.end.min(range.end);
        if start >= end || end <= cursor {
            continue;
        }
        if cursor < start {
            runs.push((cursor..start, HighlightStyle::default()));
        }
        runs.push((start..end, resolver.style(name).unwrap_or_default()));
        cursor = end;
    }

    if cursor < range.end {
        runs.push((cursor..range.end, HighlightStyle::default()));
    }
    runs
}

fn semantic_name(scope: Scope) -> Option<&'static str> {
    let scope = scope.build_string();
    let name = if scope.starts_with("comment") {
        "comment"
    } else if scope.starts_with("constant.character.escape") {
        "string.escape"
    } else if scope.starts_with("string") {
        "string"
    } else if scope.starts_with("constant.numeric") {
        "number"
    } else if scope.starts_with("constant.language.boolean") {
        "boolean"
    } else if scope.starts_with("keyword.operator") {
        "operator"
    } else if scope.starts_with("keyword") || scope.starts_with("storage") {
        "keyword"
    } else if scope.starts_with("entity.name.function") || scope.starts_with("support.function") {
        "function"
    } else if scope.starts_with("entity.name.type")
        || scope.starts_with("entity.name.class")
        || scope.starts_with("support.type")
    {
        "type"
    } else if scope.starts_with("variable") {
        "variable"
    } else if scope.starts_with("constant") {
        "constant"
    } else if scope.starts_with("punctuation") {
        "punctuation"
    } else {
        return None;
    };
    Some(name)
}

fn brace_fold_ranges(text: &str) -> Vec<FoldRange> {
    let mut starts = Vec::new();
    let mut ranges = Vec::new();

    for (line_number, line) in text.lines().enumerate() {
        let mut chars = line.chars().peekable();
        let mut quoted = false;
        let mut escaped = false;
        while let Some(character) = chars.next() {
            if !quoted && character == '/' && chars.peek() == Some(&'/') {
                break;
            }
            if character == '"' && !escaped {
                quoted = !quoted;
            } else if !quoted && character == '{' {
                starts.push(line_number);
            } else if !quoted && character == '}' {
                if let Some(start_line) = starts.pop() {
                    if start_line < line_number {
                        ranges.push(FoldRange::new(start_line, line_number));
                    }
                }
            }
            escaped = quoted && character == '\\' && !escaped;
            if character != '\\' {
                escaped = false;
            }
        }
    }
    ranges
}

/// HyperOx: semantic overrides fall back to readable, dark-editor defaults.
#[derive(Default)]
pub(crate) struct SyntaxStyles(pub std::collections::HashMap<String, gpui::Hsla>);

impl HighlightStyleResolver for SyntaxStyles {
    fn style(&self, name: &str) -> Option<HighlightStyle> {
        let root = name.split('.').next()?;
        let color = self
            .0
            .get(name)
            .or_else(|| self.0.get(root))
            .copied()
            .or_else(|| {
                let rgb = match root {
                    "comment" => 0x7f848e,
                    "string" => 0x98c379,
                    "number" => 0xd19a66,
                    "keyword" => 0xc678dd,
                    "boolean" | "constant" => 0xe5c07b,
                    "function" => 0x61afef,
                    "type" => 0xe5c07b,
                    "operator" => 0x56b6c2,
                    // Unclassified identifiers and punctuation follow the theme foreground.
                    _ => return None,
                };
                Some(gpui::rgb(rgb).into())
            });
        color.map(|color| HighlightStyle {
            color: Some(color),
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolved_styles_cover_the_requested_range_without_gaps() {
        let runs = resolve_styles(
            &[(2..4, "keyword"), (6..8, "string")],
            &(0..10),
            &SyntaxStyles::default(),
        );
        let ranges: Vec<_> = runs.into_iter().map(|(range, _)| range).collect();
        assert_eq!(ranges, vec![0..2, 2..4, 4..6, 6..8, 8..10]);
    }

    #[test]
    fn semantic_overrides_and_nested_names_resolve() {
        let color = gpui::rgb(0xc678dd).into();
        let styles = SyntaxStyles(HashMap::from([("string".into(), color)]));
        assert_eq!(styles.style("string.escape").unwrap().color, Some(color));
        assert!(styles.style("keyword").is_some());
        assert!(find_syntax("rust").is_some());
        assert!(find_syntax("rs").is_some());
        assert!(find_syntax("unknown-language").is_none());
    }

    fn parsed(language: &str, text: &str) -> SyntectHighlighter {
        let mut highlighter = SyntectHighlighter::new(language).unwrap();
        highlighter.reparse(text);
        highlighter
    }

    /// The text of every highlight called `name`; panics when an offset is not on a character boundary.
    fn named<'a>(highlighter: &SyntectHighlighter, text: &'a str, name: &str) -> Vec<&'a str> {
        let named = highlighter.highlights.iter().filter(|(_, n)| *n == name);
        named.map(|(range, _)| &text[range.clone()]).collect()
    }

    #[test]
    fn only_the_first_8192_bytes_of_a_line_are_coloured_up_to_a_whole_character() {
        // A comment of the lead and then as many of the character as reach the length; where its colour ends.
        for (lead, character, len, end) in [
            ("//", "a", 8191, 8191),
            ("//", "a", 8192, 8192),
            ("//", "a", 8193, 8192),
            ("//", "a", 20_000, 8192),
            ("//a", "\u{e9}", 9001, 8191),
            ("//", "\u{1f600}", 9002, 8190),
        ] {
            let line = lead.to_owned() + &character.repeat((len - lead.len()) / character.len());
            assert_eq!(line.len(), len);
            let highlighter = parsed("rust", &line);
            assert_eq!(
                highlighter.highlights.last().unwrap(),
                &(2..end, "comment"),
                "{len} bytes of {character}"
            );
            // The rest is drawn, in the plain style.
            let runs = resolve_styles(&highlighter.highlights, &(0..len), &SyntaxStyles::default());
            assert_eq!(runs.last().unwrap().0.end, len);
            assert_eq!(
                runs.last().unwrap().1 == HighlightStyle::default(),
                end < len
            );
        }
    }

    #[test]
    fn lines_after_an_over_long_one_keep_their_places_and_do_not_take_its_colour() {
        // How a line opens, its bytes without the ending, and whether the next line is code. A line
        // of 8192 bytes with its ending is parsed whole: what it leaves open goes on, as before.
        for (open, len, fresh) in [
            ("// ", 9000, true),
            ("/* ", 9000, true),
            ("let s = \"", 9000, true),
            ("/* ", 8192, true),
            ("/* ", 8190, false),
            ("/* ", 10, false),
            ("let s = \"", 20, false),
        ] {
            for ending in ["\n", "\r\n"] {
                let long = open.to_owned() + &"\u{e9}".repeat((len - open.len()) / 2);
                let long = format!(
                    "{long:x<len$}",
                    len = long.chars().count() + len - long.len()
                );
                assert_eq!(long.len(), len);
                let text = format!(
                    "let a = 41; // \u{e9}\u{1f600}{ending}{long}{ending}let b = 42; // \u{e9}{ending}let c = 43;"
                );
                let numbers = named(&parsed("rust", &text), &text, "number");
                let want: &[&str] = if fresh { &["41", "42", "43"] } else { &["41"] };
                assert_eq!(numbers, want, "{open:?}, {len} bytes, {ending:?}");
            }
        }
    }

    #[test]
    fn empty_text_has_no_highlights_and_clears_the_last_ones() {
        let mut highlighter = parsed("rust", "let a = 41;");
        assert!(!highlighter.highlights.is_empty());
        for text in ["", "\n", "\r\n\r\n"] {
            highlighter.reparse(text);
            assert!(
                highlighter.highlights.is_empty(),
                "{text:?}: {:?}",
                highlighter.highlights
            );
        }
    }

    #[test]
    fn a_line_of_two_megabytes_does_not_hold_up_the_highlighter() {
        let text = "a={b:[1,\"x\"]};".repeat(150_000);
        // Loading the syntaxes is not part of it.
        parsed("js", "a");
        let start = std::time::Instant::now();
        let highlighter = parsed("js", &text);
        // Generous on purpose: only parsing the whole line, not a slow machine, takes this long.
        assert!(
            start.elapsed() < std::time::Duration::from_secs(60),
            "{:?}",
            start.elapsed()
        );
        assert!(named(&highlighter, &text, "number").len() > 100);
        assert!(highlighter.highlights.last().unwrap().0.end <= MAX_LINE_BYTES);
    }
}
