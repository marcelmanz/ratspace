//! Preview the local name and accent together before applying them to every session.
use super::*;
use profiles::{Accent, Profile};

pub(super) struct Editor {
    host: String,
    draft: Profile,
    swatches: Rect,
}

impl Remotes {
    pub(super) fn edit_profile(&mut self) {
        let Some(row) = self.rows.get(self.selected) else {
            return;
        };
        let host = row.host();
        self.editor = Some(Editor {
            host: host.into(),
            draft: self.profiles.get(host).cloned().unwrap_or_default(),
            swatches: Rect::default(),
        });
    }

    pub(super) fn edit_key(&mut self, key: KeyCode) -> Result<()> {
        let Some(editor) = &mut self.editor else {
            return Ok(());
        };
        self.message.clear();
        match key {
            KeyCode::Esc => self.editor = None,
            KeyCode::Enter => {
                editor.draft.name = editor.draft.name.trim().into();
                self.profiles = profiles::save(&editor.host, editor.draft.clone())?;
                self.editor = None;
                self.rebuild();
            }
            KeyCode::Backspace => {
                editor.draft.name.pop();
            }
            KeyCode::Delete => editor.draft = Profile::default(),
            KeyCode::Char(c) => editor.append(&c.to_string()),
            KeyCode::Left | KeyCode::BackTab => editor.cycle(-1),
            KeyCode::Right | KeyCode::Tab => editor.cycle(1),
            _ => {}
        }
        Ok(())
    }
}

impl Editor {
    pub(super) fn append(&mut self, text: &str) {
        let left = 32usize.saturating_sub(self.draft.name.chars().count());
        self.draft
            .name
            .extend(text.chars().filter(|c| !c.is_control()).take(left));
    }

    fn cycle(&mut self, step: isize) {
        let colors = Accent::ALL;
        let i = colors.iter().position(|&x| x == self.draft.color).unwrap();
        self.draft.color = colors[(i as isize + step).rem_euclid(colors.len() as isize) as usize];
    }

    pub(super) fn mouse(&mut self, m: &crossterm::event::MouseEvent) -> bool {
        if m.kind == MouseEventKind::Down(MouseButton::Left)
            && self.swatches.contains((m.column, m.row).into())
        {
            self.draft.color = Accent::ALL[usize::from(m.column - self.swatches.x) / 3];
            return true;
        }
        false
    }

    pub(super) fn render(&mut self, buf: &mut Buffer, theme: &PickerTheme, message: &str) {
        let color = self.draft.color.fg();
        let title = format!("Edit remote · {}", self.host);
        let Panel { table, footer } = theme.panel(buf, &title, 48, 4, 0, 3);
        let mut rows = table.rows();
        if (4..6).contains(&buf.area.height) {
            Line::from(title)
                .fg(theme.accent)
                .bold()
                .render(rows.next().unwrap(), buf);
        }
        let name = rows.next().unwrap();
        let prompt = Line::from(vec![
            " Name  ".fg(theme.ui.muted),
            self.draft.name.as_str().fg(theme.ui.text),
            "▌".fg(color),
        ]);
        let shift = prompt.width().saturating_sub(usize::from(name.width));
        ratatui::widgets::Paragraph::new(prompt)
            .scroll((0, shift as u16))
            .bg(theme.ui.selected)
            .render(name, buf);
        self.swatches = Rect::default();
        if let Some(row) = rows.next() {
            let mut line = Line::default();
            self.swatches = Rect::new(row.x, row.y, row.width.min(Accent::ALL.len() as u16 * 3), 1);
            for c in Accent::ALL {
                let symbol = if c == self.draft.color {
                    "[●]"
                } else {
                    " ● "
                };
                line.push_span(symbol.fg(c.fg()));
            }
            line.push_span(format!("  {:?}", self.draft.color).fg(color));
            line.render(row, buf);
        }
        if table.height >= 3 && buf.area.height >= 6 {
            let preview = table.rows().next_back().unwrap();
            Line::from(vec![
                " ⠿ ".fg(theme.ui.muted),
                self.draft.label(&self.host).fg(color),
                " · terminal".fg(theme.ui.text),
            ])
            .render(preview, buf);
        }
        if message.is_empty() {
            let mut hints = Line::default();
            for (key, action) in [
                ("↵", "Save"),
                ("←→", "Color"),
                ("Esc", "Cancel"),
                ("Del", "Reset"),
            ] {
                theme.hint(&mut hints, footer.width, key, action);
            }
            hints.centered().render(footer, buf);
        } else {
            Line::from(message).fg(theme.accent).render(footer, buf);
        }
    }
}
