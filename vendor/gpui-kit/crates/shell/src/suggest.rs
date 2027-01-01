// HyperOx: the grey rest of the word being typed in an editor, from this file's words or else the
// language's keywords. No popup menu.
use gpui::{App, SharedString, Task, Window};
use gpui_base::input::{
    CompletionProvider, Rope,
    lsp_types::{
        CompletionContext, CompletionResponse, InlineCompletionContext, InlineCompletionItem,
        InlineCompletionResponse,
    },
};

/// How far each side of the cursor is searched.
const REACH: usize = 200 * 1024;
/// Longer runs are data (base64, hashes), not words anyone types.
const MAX_WORD: usize = 100;

pub(crate) struct WordSuggestions(pub(crate) SharedString);

impl CompletionProvider for WordSuggestions {
    fn completions(
        &self,
        _: &Rope,
        _: usize,
        _: CompletionContext,
        _: &mut Window,
        _: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        Task::ready(Ok(CompletionResponse::Array(Vec::new())))
    }

    fn inline_completion(
        &self,
        text: &Rope,
        offset: usize,
        _: InlineCompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<InlineCompletionResponse>> {
        let (text, language) = (text.clone(), self.0.clone());
        cx.background_executor().spawn(async move {
            let items = suggest(&text, offset, &language).map(|rest| InlineCompletionItem {
                insert_text: rest,
                filter_text: None,
                range: None,
                command: None,
                insert_text_format: None,
            });
            Ok(InlineCompletionResponse::Array(items.into_iter().collect()))
        })
    }

    fn is_completion_trigger(&self, _: usize, _: &str, _: &mut App) -> bool {
        false
    }
}

// A combining accent belongs to the letter before it.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || ('\u{300}'..='\u{36f}').contains(&c)
}

/// The rest of the word that ends at byte `offset`.
fn suggest(text: &Rope, offset: usize, language: &str) -> Option<String> {
    if offset > text.len() || !text.is_char_boundary(offset) {
        return None;
    }
    // The grey text is painted over what follows, so only closing characters may follow.
    let follows = text.chars_at(offset).take_while(|c| *c != '\n');
    if follows.take(200).any(|c| !c.is_whitespace() && !")]}>\"'`;,".contains(c)) {
        return None;
    }
    let mut typed: Vec<char> = text
        .chars_at(offset)
        .reversed()
        .take_while(|c| is_word(*c))
        .take(MAX_WORD)
        .collect();
    typed.reverse();
    if typed.len() < 2 || typed.len() == MAX_WORD || typed[0].is_numeric() {
        return None;
    }
    let typed_bytes: usize = typed.iter().map(|c| c.len_utf8()).sum();

    let boundary = |mut at: usize| {
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let start = boundary(offset.saturating_sub(REACH));
    let end = boundary((offset + REACH).min(text.len()));

    // (gap to the typed word, comes after it) and where the candidate is.
    let mut best: Option<((usize, bool), usize, usize)> = None;
    let (mut at, mut word_start, mut matches) = (start, start, false);
    // A word cut by the start of the search counts as too long.
    let cut = text.chars_at(start).reversed().next().is_some_and(is_word);
    let mut length = if cut { MAX_WORD + 1 } else { 0 };
    for c in text.chars_at(start).map(Some).chain([None]) {
        if let Some(c) = c.filter(|c| is_word(*c)) {
            if length == 0 {
                (word_start, matches) = (at, true);
            }
            if length < typed.len() {
                matches &= c == typed[length];
            }
            length = (length + 1).min(MAX_WORD + 1);
        } else {
            if matches && length > typed.len() && length <= MAX_WORD {
                let after = word_start >= offset;
                let gap = if after {
                    word_start - offset
                } else {
                    offset - typed_bytes - at
                };
                if best.is_none_or(|(key, ..)| (gap, after) < key) {
                    best = Some(((gap, after), word_start, at));
                }
            }
            (length, matches) = (0, false);
        }
        at += c.map_or(0, char::len_utf8);
        if at >= end && (length == 0 || length > MAX_WORD) {
            break;
        }
    }
    if let Some((_, from, to)) = best {
        return Some(text.slice(from + typed_bytes..to).to_string());
    }

    let typed_text: String = typed.iter().collect();
    keywords(language)
        .split_whitespace()
        .filter_map(|keyword| keyword.strip_prefix(typed_text.as_str()))
        .filter(|rest| rest.len() > 1 || (!rest.is_empty() && typed.len() > 3))
        .min_by_key(|rest| rest.len())
        .map(str::to_owned)
}

fn keywords(language: &str) -> &'static str {
    match language {
        "js" | "ts" | "javascript" | "typescript" => {
            "async await break case catch class const continue debugger default delete else \
             export extends false finally for function if import instanceof interface let new \
             null return static super switch this throw true try type typeof undefined var void \
             while yield"
        }
        "rs" | "rust" => {
            "async await break const continue crate else enum extern false fn for if impl let \
             loop match mod move mut pub ref return self static struct super trait true type \
             unsafe use where while"
        }
        "py" | "python" => {
            "False None True and assert async await break class continue def del elif else \
             except finally for from global if import in is lambda nonlocal not or pass raise \
             return try while with yield"
        }
        "go" => {
            "break case chan const continue default defer else fallthrough false for func go \
             goto if import interface map nil package range return select struct switch true \
             type var"
        }
        "c" | "h" | "cpp" | "hpp" => {
            "auto bool break case catch char class const constexpr continue default delete do \
             double else enum explicit extern false float for friend if inline int long \
             namespace new nullptr private protected public return short signed sizeof static \
             struct switch template this throw true try typedef typename union unsigned using \
             virtual void volatile while"
        }
        "java" => {
            "abstract boolean break byte case catch char class continue default do double else \
             enum extends false final finally float for if implements import instanceof int \
             interface long new null package private protected public return short static \
             super switch synchronized this throw throws transient true try void volatile while"
        }
        "json" | "yaml" | "yml" => "true false null",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` marks the cursor.
    fn at(marked: &str, language: &str) -> Option<String> {
        let offset = marked.find('|').expect("cursor");
        suggest(&Rope::from(marked.replacen('|', "", 1)), offset, language)
    }

    #[test]
    fn the_nearest_word_of_the_file_wins_and_the_earlier_one_on_a_tie() {
        assert_eq!(at("alpha al|", "txt").as_deref(), Some("pha"));
        assert_eq!(at("alone alpha al|\nalso", "txt").as_deref(), Some("pha"));
        assert_eq!(at("alpha al|\nalso", "txt").as_deref(), Some("pha"));
        assert_eq!(at("al|\nx alone alpha", "txt").as_deref(), Some("one"));
        assert_eq!(at("größe_2 gr|", "txt").as_deref(), Some("öße_2"));
    }

    #[test]
    fn nothing_for_a_short_start_a_number_or_inside_a_word() {
        assert_eq!(at("alpha a|", "txt"), None);
        assert_eq!(at("12345 12|", "txt"), None);
        assert_eq!(at("alpha al|x", "txt"), None);
        assert_eq!(at("alpha al| x", "txt"), None);
        assert_eq!(at("alpha (al|);", "txt").as_deref(), Some("pha"));
        assert_eq!(at("Alpha al|", "txt"), None);
        assert_eq!(at("al al|", "txt"), None);
    }

    #[test]
    fn a_keyword_fills_in_when_the_file_has_no_word() {
        assert_eq!(at("ret|", "rs").as_deref(), Some("urn"));
        assert_eq!(at("ret|", "md"), None);
        assert_eq!(at("fals|", "json").as_deref(), Some("e"));
        assert_eq!(at("nul|", "json"), None);
        assert_eq!(at("retain ret|", "rs").as_deref(), Some("ain"));
    }

    #[test]
    fn the_ends_of_the_text_and_offsets_that_are_no_place_in_it() {
        for (marked, want) in [
            ("|", None),
            ("|\nalpha", None),
            ("|alpha", None),
            ("al|", None),
            ("al|\nalpha", Some("pha")),
            ("__init__ __|", Some("init__")),
            ("return|", None),
        ] {
            assert_eq!(at(marked, "rs").as_deref(), want, "{marked:?}");
        }
        // Past the end, and inside the two bytes of "ö".
        for (text, offset) in [("", 1), ("alpha al", 9), ("alpha al", usize::MAX), ("größe", 3)] {
            assert_eq!(suggest(&Rope::from(text), offset, "rs"), None, "{text:?} {offset}");
        }
    }

    #[test]
    fn letters_of_every_script_are_words_and_emoji_are_not() {
        for (marked, want) in [
            ("Straße_größe Straß|", Some("e_größe")),
            ("日本語 日本|", Some("語")),
            ("ÄPFEL äp|", None),
            ("🎉alpha🎉 al|", Some("pha")),
            ("alpha 🎉al|", Some("pha")),
            ("alpha al|🎉", None),
            ("alpha al|\u{301}", None),
        ] {
            assert_eq!(at(marked, "txt").as_deref(), want, "{marked:?}");
        }
    }

    // "café" written as "e" and a combining accent: "cafe" is another word.
    #[test]
    fn a_word_with_a_combining_mark_is_whole_or_not_suggested() {
        let rest = at("cafe\u{301}s ca|", "txt");
        assert!(rest.is_none() || rest.as_deref() == Some("fe\u{301}s"), "{rest:?}");
    }

    #[test]
    fn only_closing_characters_and_a_line_end_may_follow() {
        for follows in ["", ")", "]", "}", ">", "\"", "'", "`", ";", ",", ");", " ) ", "\t}", "\nx", "\r\nx", ")\r\nx"] {
            assert_eq!(at(&format!("alpha\r\nal|{follows}"), "txt").as_deref(), Some("pha"), "{follows:?}");
        }
        for follows in [".", ":", "(", "x", " x", "_", "1", "=", ") + b", "\u{a0}x"] {
            assert_eq!(at(&format!("alpha\r\nal|{follows}"), "txt"), None, "{follows:?}");
        }
    }

    #[test]
    fn a_word_of_100_characters_is_suggested_and_a_longer_one_is_not() {
        let word = |n: usize| format!("a{}", "b".repeat(n - 1));
        assert_eq!(at(&format!("{} ab|", word(100)), "txt"), Some("b".repeat(98)));
        assert_eq!(at(&format!("{} ab|", word(101)), "txt"), None);
        assert_eq!(at(&format!("{} {}|", word(100), word(99)), "txt").as_deref(), Some("b"));
        assert_eq!(at(&format!("{} {}|", word(101), word(100)), "txt"), None);
    }

    #[test]
    fn in_400_kb_on_one_line_only_whole_words_within_reach_count() {
        // "alalpha" before the cursor: wholly in reach, then cut after "al", then out of reach.
        for (gap, want) in [(REACH - 10, Some("alpha")), (REACH - 8, None), (REACH * 2, None)] {
            assert_eq!(at(&format!("alalpha{} al|", " ".repeat(gap)), "txt").as_deref(), want, "before, {gap}");
        }
        // After it: a word that begins in reach is read to its end.
        for (gap, want) in [(REACH - 2, Some("alpha")), (REACH - 1, None), (REACH * 2, None)] {
            assert_eq!(at(&format!("al|\n{}alalpha", " ".repeat(gap)), "txt").as_deref(), want, "after, {gap}");
        }
        let data = "a".repeat(400 * 1024);
        assert_eq!(at(&format!("{data} aa|"), "txt"), None);
        assert_eq!(at(&format!("{data}|"), "txt"), None);
        assert_eq!(at(&format!("aab {} aa|\n{data}", "1 ".repeat(50 * 1024)), "txt").as_deref(), Some("b"));
    }
}
