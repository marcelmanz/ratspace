use super::{Deletion, Entry, Mode, Picker};
use crate::ui;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Style, Stylize},
    text::Line,
    widgets::{Clear, Widget},
};

impl Picker {
    pub fn draw(&mut self, buf: &mut Buffer) {
        let area = buf.area;
        self.confirmation_visible = false;
        if area.is_empty() {
            return;
        }
        self.theme.ui.sky(buf, self.tick);
        if let Some(delete) = &self.deleting {
            self.confirmation_visible = self.draw_confirmation(buf, delete);
            return;
        }
        let width = area.width.saturating_sub(2).clamp(1, 60);
        let left = (area.width - width) / 2;
        let logo = width >= ui::logo_width() && area.height >= 17;
        let header = if area.height < 4 {
            0
        } else if logo {
            ui::LOGO.len() as u16 + 4
        } else {
            2
        };
        let footer = if area.height < 3 {
            0
        } else if area.height < 6 {
            1
        } else {
            2
        };
        let height = usize::from(area.height - header - footer)
            .min(self.count().max(1))
            .min(12) as u16;
        let top = (area.height - header - height - footer) / 2;
        let table = Rect::new(left, top + header, width, height);
        let text = Style::default().fg(self.theme.ui.text);
        let muted = text.fg(self.theme.ui.muted);
        let accent = text.fg(self.theme.accent);
        // Keep the starfield clear of the wordmark, labels and prompt.
        let panel = Rect::new(left, top, width, header + height + footer);
        Clear.render(panel, buf);
        buf.set_style(panel, text.bg(self.theme.ui.background()));
        if logo {
            ui::wordmark(buf, top, text.bold());
        }
        if header > 0 {
            let y = table.y - 2;
            let title = if self.sessions.is_empty() && self.mode != Mode::Attach {
                "New session"
            } else {
                "Sessions"
            };
            let label = if !logo && width >= 25 {
                format!("ratspace / {title}")
            } else {
                title.to_owned()
            };
            let (x, _) = buf.set_stringn(left, y, &label, width as usize, accent.bold());
            let counter = if self.count() > height as usize {
                format!("  {}/{}", self.selected + 1, self.count())
            } else {
                String::new()
            };
            let right = table.right().saturating_sub(counter.len() as u16);
            if right > x + 2 {
                buf.set_string(
                    x + 2,
                    y,
                    "─".repeat((right - x - 2) as usize),
                    text.fg(self.theme.ui.active),
                );
                buf.set_string(right, y, counter, muted);
            }
        }
        self.offset = self
            .offset
            .min(self.selected)
            .max((self.selected + 1).saturating_sub(height as usize))
            .min(self.count().saturating_sub(height as usize));
        self.rows = table;
        if self.count() == 0 {
            buf.set_stringn(left, table.y, "No running sessions", width as usize, muted);
            self.rows.height = 0;
        } else {
            for (row, line) in table.rows().enumerate() {
                self.draw_row(buf, line, self.offset + row);
            }
        }
        if footer > 0 {
            let action = match self.sessions.get(self.selected) {
                Some(s) if self.current.as_ref() == Some(s.name()) => "Back",
                Some(s) if s.attached() => "Details",
                Some(Entry::Saved(_)) => "Restore",
                Some(_) if self.mode == Mode::Switch => "Switch",
                Some(_) => "Resume",
                None => "Create",
            };
            let mut hints = Line::default();
            let mut add = |key: &'static str, action: &'static str| {
                let used = hints.width();
                let gap = if used == 0 {
                    ""
                } else if width < 27 {
                    " "
                } else {
                    "   "
                };
                if used + gap.len() + key.chars().count() + 1 + action.len() <= width as usize {
                    hints.push_span(gap);
                    hints.push_span(key.fg(self.theme.accent));
                    hints.push_span(format!(" {action}").fg(self.theme.ui.muted));
                }
            };
            if self.count() > 0 {
                add(if width < 27 { "↵" } else { "Enter" }, action);
            }
            if matches!(self.sessions.get(self.selected), Some(Entry::Live(_))) {
                add("r", "Reload");
            }
            if self.selected < self.sessions.len() {
                add("d", "Delete");
            }
            if self.mode == Mode::Switch && !self.editing {
                add("n", "New");
            }
            if self.count() > 1 {
                add("↑↓", "Select");
            }
            add("Esc", "Cancel");
            let line = match &self.message {
                Some(message) => Line::from(message.as_str()).fg(self.theme.accent),
                None => hints,
            };
            let line = if line.width() <= width as usize {
                line.centered()
            } else {
                line
            };
            line.render(Rect::new(left, panel.bottom() - 1, width, 1), buf);
        }
    }

    fn draw_confirmation(&self, buf: &mut Buffer, delete: &Deletion) -> bool {
        let width = buf.area.width.min(60);
        let (name, detail, compact) = match delete {
            Deletion::Saved(name, _) => (
                name,
                "Only the saved layout will be removed.",
                "Saved layout",
            ),
            Deletion::Live(info) if self.current.as_ref() == Some(&info.name) => {
                (&info.name, "Closes this desktop", "Closes apps")
            }
            Deletion::Live(info) if info.attached => (
                &info.name,
                "The viewer and all programs will close.",
                "Closes apps",
            ),
            Deletion::Live(info) => (&info.name, "All programs will stop.", "Stops apps"),
        };
        let warning = if detail.len() <= usize::from(width) {
            detail
        } else {
            compact
        };
        let height = buf.area.height.min(4);
        let panel = Rect::new(
            (buf.area.width - width) / 2,
            (buf.area.height - height) / 2,
            width,
            height,
        );
        Clear.render(panel, buf);
        buf.set_style(
            panel,
            Style::default()
                .bg(self.theme.ui.background())
                .fg(self.theme.ui.text),
        );
        let row = |y| Rect::new(panel.x, y, width, 1);
        // Never allow confirmation if a clipped name could identify the wrong desktop.
        if height < 3 || usize::from(width) < name.as_str().len().max(warning.len()).max(11) {
            Line::from("Resize to delete")
                .centered()
                .render(row(panel.y), buf);
            return false;
        }
        let title = format!("Delete '{name}'?");
        let label = if title.len() <= usize::from(width) {
            &title
        } else {
            name.as_str()
        };
        Line::from(label)
            .fg(self.theme.accent)
            .bold()
            .centered()
            .render(row(panel.y), buf);
        Line::from(warning).centered().render(row(panel.y + 1), buf);
        let actions = if width >= 19 {
            Line::from(vec![
                "y".fg(self.theme.accent),
                " Delete   ".into(),
                "n".fg(self.theme.accent),
                " Cancel".into(),
            ])
        } else {
            Line::from("Delete? y/N").fg(self.theme.accent)
        };
        actions.centered().render(row(panel.bottom() - 1), buf);
        true
    }

    fn draw_row(&self, buf: &mut Buffer, row: Rect, index: usize) {
        let selected = index == self.selected;
        let text = Style::default().fg(self.theme.ui.text);
        let muted = text.fg(self.theme.ui.muted);
        let accent = text.fg(self.theme.accent);
        if selected {
            buf.set_style(row, text.bg(self.theme.ui.selected));
        }
        let inset = if row.width >= 8 { 3 } else { 0 };
        let x = row.x + inset;
        let available = usize::from(row.width - inset);
        if let Some(s) = self.sessions.get(index) {
            let label = if self.current.as_ref() == Some(s.name()) {
                "Current"
            } else if s.attached() {
                "Attached"
            } else if matches!(s, Entry::Saved(_)) {
                "Saved"
            } else {
                "Detached"
            };
            let dot = if label == "Current" {
                self.theme.accent
            } else if s.attached() || matches!(s, Entry::Saved(_)) {
                self.theme.ui.muted
            } else {
                self.theme.available
            };
            let mut end = row.right();
            if row.width >= 23 {
                end -= 13;
                buf.set_string(end + 1, row.y, "●", text.fg(dot));
                buf.set_string(end + 3, row.y, label, if selected { text } else { muted });
            } else if row.width >= 16 {
                end -= 9;
                buf.set_string(end + 1, row.y, label, text.fg(dot));
            }
            if row.width >= 45
                && let Entry::Live(info) = s
            {
                let (w, h) = (info.width, info.height);
                end -= 15;
                buf.set_string(end, row.y, format!("{w:>4} × {h:<4}"), muted);
            }
            if selected && inset > 0 {
                buf.set_string(row.x, row.y, " ▸", accent);
            }
            let max = usize::from(end - x);
            let name = s.name().as_str();
            let style = if selected { accent.bold() } else { text };
            if name.len() > max {
                buf.set_stringn(x, row.y, name, max - 1, style);
                buf.set_string(end - 1, row.y, "…", style);
            } else {
                buf.set_string(x, row.y, name, style);
            }
        } else {
            if inset > 0 {
                buf.set_string(row.x, row.y, " +", if selected { accent } else { muted });
            }
            if (!selected || !self.editing) && self.name.is_empty() {
                buf.set_stringn(x, row.y, "New session", available, muted);
            } else {
                let name = &self.name[self
                    .name
                    .len()
                    .saturating_sub(available - usize::from(selected && self.editing))..];
                let (cursor, _) = buf.set_stringn(x, row.y, name, available, text.bold());
                if selected && self.editing {
                    buf.set_string(cursor, row.y, "▌", accent);
                    if name.is_empty() && available > 1 {
                        buf.set_stringn(
                            cursor + 1,
                            row.y,
                            "Type a session name",
                            available - 1,
                            muted,
                        );
                    }
                }
            }
        }
    }
}
