use super::*;
const HELP: &str = r#"# Prompt Builder

Connect inputs, then type a variable or use Ctrl+T for a template.

| Variable | Inserts |
| --- | --- |
| {{file}} | Selected file and excerpt |
| {{screenshot}} | Captured PNG path |
| {{terminal}} | Visible terminal output |
| {{diff}} | Current patch |
| {{errors}} | Failed command output |
| {{latest}} | Latest Runner output |
| {{text}} | Connected text |

**Examples**

Fix {{errors}} and review {{diff}}.

Explain {{file}} using {{terminal}}.

Tab selects the destination. Enter pastes the review. Ctrl+P sends it with Enter, or auto-publishes once when all inputs are ready. Esc cancels.
"#;

pub(super) fn complete(draft: &str) -> bool {
    draft.split("{{").skip(1).all(|part| {
        part.split_once("}}")
            .is_some_and(|(key, _)| context::input_label(key).is_some())
    })
}

pub(super) fn highlight(text: &str) -> Text<'_> {
    Text::from(
        text.split('\n')
            .map(|mut line| {
                let mut spans = Vec::new();
                while let Some((before, tail)) = line.split_once("{{") {
                    spans.push(Span::raw(before));
                    let end = tail.find("}}").map_or(tail.len(), |i| i + 2);
                    let var = &line[before.len()..before.len() + 2 + end];
                    spans.push(
                        var.fg(if complete(var) { GREEN } else { Color::Yellow })
                            .bold(),
                    );
                    line = &tail[end..];
                }
                spans.push(Span::raw(line));
                Line::from(spans)
            })
            .collect::<Vec<_>>(),
    )
}

pub(super) fn help(buf: &mut Buffer, scroll: &mut u16) {
    let [body, hint] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(buf.area);
    if body.is_empty() {
        return;
    }
    let width = body.width.saturating_sub(1).max(1);
    let lines = crate::components::document::markdown::render(HELP, width);
    let p = Paragraph::new(lines).wrap(widgets::Wrap { trim: false });
    let count = p.line_count(width);
    *scroll = (*scroll).min(count.saturating_sub(body.height.into()) as u16);
    p.scroll((*scroll, 0)).render(Rect { width, ..body }, buf);
    crate::components::scrollbar(buf, body, count, body.height.into(), (*scroll).into());
    Line::from(" ↑↓ scroll   ? or Esc back")
        .fg(MUTED)
        .render(hint, buf);
}
