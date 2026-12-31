pub(super) mod html;
mod html5minify;
pub(super) mod markdown;

use std::sync::Arc;

use crate::text::{
    document::ParsedDocument,
    node::{BlockNode, NodeContext, Paragraph, Span},
};

// HyperOx: reading, drawing and dropping a tree recurse once per level.
pub(crate) const MAX_DEPTH: usize = 100;

// HyperOx: parsing takes time with the square of the depth, so text far past the limit is not parsed. The margin
// keeps ordinary text away from it; what nests less is measured on the parsed tree.
const FAR_TOO_DEEP: usize = 5 * MAX_DEPTH;

// Elements that stay open one inside another: `p`, `li`, `td` and their like end the one before.
const NESTING_TAGS: [&str; 23] = [
    "article", "b", "big", "blockquote", "center", "code", "del", "div", "em", "font", "i", "ins", "mark", "ol", "s",
    "section", "small", "span", "strong", "sub", "sup", "u", "ul",
];

/// HyperOx: whether more than `FAR_TOO_DEEP` elements are open at once. `open` carries over between calls.
pub(super) fn tags_too_deep(source: &str, open: &mut usize) -> bool {
    for (at, _) in source.match_indices('<') {
        let tag = &source[at + 1..];
        let (closing, tag) = tag.strip_prefix('/').map_or((false, tag), |tag| (true, tag));
        // `Vec<S>` and a tag named in inline code open nothing.
        if !closing && source[..at].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '`' | ':')) {
            continue;
        }
        let name = &tag[..tag.bytes().take_while(u8::is_ascii_alphanumeric).count()];
        if !NESTING_TAGS.iter().any(|t| t.eq_ignore_ascii_case(name)) {
            continue;
        }
        if closing {
            *open = open.saturating_sub(1);
        } else {
            *open += 1;
            if *open > FAR_TOO_DEEP {
                return true;
            }
        }
    }
    false
}

/// HyperOx: how many quotes and lists `line` opens or continues, and what follows their marks.
fn containers(line: &[u8]) -> (usize, &[u8]) {
    let (mut levels, mut rest) = (0, line.trim_ascii_start());
    loop {
        let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        let mark = match rest.get(digits) {
            Some(b'>') if digits == 0 => 1,
            Some(b'-' | b'+' | b'*') if digits == 0 => 1,
            Some(b'.' | b')') if (1..10).contains(&digits) => digits + 1,
            _ => break,
        };
        // A list mark stands alone.
        if rest[0] != b'>' && rest.get(mark).is_some_and(|b| !b.is_ascii_whitespace()) {
            break;
        }
        levels += 1;
        rest = rest[mark..].trim_ascii_start();
    }
    (levels, rest)
}

/// HyperOx: whether Markdown nests far past the limit, in time linear in its length. Fenced code is not looked into.
pub(super) fn markdown_too_deep(source: &str) -> bool {
    let mut fence = None;
    let mut open = 0;
    for line in source.lines() {
        let (levels, rest) = containers(line.as_bytes());
        let mark = rest.first().copied().unwrap_or_default();
        let run = rest.iter().take_while(|b| **b == mark).count();
        if let Some((of, length)) = fence {
            if mark == of && run >= length && rest[run..].trim_ascii().is_empty() {
                fence = None;
            }
            continue;
        }
        if run >= 3 && (mark == b'~' || mark == b'`' && !rest[run..].contains(&b'`')) {
            fence = Some((mark, run));
            continue;
        }
        // A line of one mark is a ruler.
        let mut marks = line.bytes().filter(|b| !b.is_ascii_whitespace());
        if marks.next().is_some_and(|first| matches!(first, b'-' | b'*' | b'_') && marks.all(|b| b == first)) {
            continue;
        }
        if levels > FAR_TOO_DEEP || tags_too_deep(line, &mut open) {
            return true;
        }
        // Emphasis inside emphasis: two marks a level, up against a word.
        let mut emphasis = 0;
        for byte in line.bytes() {
            if matches!(byte, b'*' | b'_') {
                emphasis += 1;
                continue;
            }
            if emphasis > 2 * FAR_TOO_DEEP && byte.is_ascii_alphanumeric() {
                return true;
            }
            emphasis = 0;
        }
    }
    false
}

/// HyperOx: the text as it is, for what cannot be shown as a tree.
pub(super) fn plain(source: &str, cx: &NodeContext) -> ParsedDocument {
    let mut paragraph = Paragraph::new(source.to_string());
    paragraph.set_span(Span {
        start: cx.offset,
        end: cx.offset + source.len(),
    });
    ParsedDocument {
        source: source.to_string().into(),
        blocks: Arc::new(vec![BlockNode::Paragraph(paragraph)]),
    }
}
