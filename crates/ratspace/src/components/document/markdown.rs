//! Markdown formatting for the live preview.
use super::{BLUE, GREEN, MUTED, limited};
use ratspace_component::prelude::*;

#[derive(Clone)]
struct MarkdownStyle;

impl tui_markdown::StyleSheet for MarkdownStyle {
    fn heading(&self, _: u8) -> Style {
        Style::new().fg(BLUE).bold()
    }

    fn heading_marker(&self, _: u8) -> &str {
        ""
    }

    fn code(&self) -> Style {
        Style::new().fg(GREEN)
    }

    fn code_block_fence(&self) -> &str {
        ""
    }

    fn link(&self) -> Style {
        Style::new().fg(BLUE).underlined()
    }

    fn table_border(&self) -> Style {
        Style::new().fg(MUTED)
    }

    fn table_header(&self) -> Style {
        Style::new().fg(BLUE).bold()
    }
}

pub(in crate::components) fn render(text: &str, width: u16) -> Vec<Line<'static>> {
    let options = tui_markdown::Options::new(MarkdownStyle).table_width(width.max(1));
    let rendered = tui_markdown::from_str_with_options(text, &options);
    // The parser borrows the input. Own its spans so scrolling needs no reparsing.
    limited(rendered.lines.into_iter().map(|mut line| {
        // Keep Ratspace's compact task indicators. Only replace a separate
        // list marker span, never literal Markdown inside a code block.
        if let [marker, _, ..] = line.spans.as_mut_slice() {
            match marker.content.as_ref() {
                "- [x] " => {
                    *marker = "✓ ".into();
                    line.style = line.style.fg(GREEN);
                }
                "- [ ] " => {
                    *marker = "○ ".into();
                    line.style = line.style.fg(MUTED);
                }
                "- " => *marker = "• ".into(),
                _ => {}
            }
        }
        Line {
            style: line.style,
            alignment: line.alignment,
            spans: line
                .spans
                .into_iter()
                .map(|span| Span::styled(span.content.into_owned(), span.style))
                .collect(),
        }
    }))
}
