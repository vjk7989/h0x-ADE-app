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
