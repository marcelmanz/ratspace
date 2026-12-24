use super::{Mode, Picker};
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
        if area.is_empty() {
            return;
        }
        self.ui.sky(buf, self.tick);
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
        let text = Style::default().fg(self.ui.text);
        let muted = text.fg(self.ui.muted);
        let accent = text.fg(self.accent);
        // Keep the starfield clear of the wordmark, labels and prompt.
        let panel = Rect::new(left, top, width, header + height + footer);
        Clear.render(panel, buf);
        buf.set_style(panel, text.bg(self.ui.background()));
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
                    text.fg(self.ui.active),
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
                Some(s) if self.current.as_ref() == Some(&s.name) => "Back",
                Some(s) if s.attached => "Details",
                Some(s) if s.size.is_none() => "Restore",
                Some(_) if self.mode == Mode::Switch => "Switch",
                Some(_) => "Resume",
                None => "Create",
            };
            let mut hints = Vec::new();
            if self.count() > 1 && width >= 40 {
                hints.extend(["↑↓".fg(self.accent), " Select    ".fg(self.ui.muted)]);
            }
            if self.count() > 0 {
                hints.extend([
                    "Enter".fg(self.accent),
                    format!(" {action}").fg(self.ui.muted),
                ]);
            }
            if self.mode == Mode::Switch && !self.editing && width >= 49 {
                hints.extend(["    n".fg(self.accent), " New".fg(self.ui.muted)]);
            }
            if width >= 27 {
                hints.extend(["    Esc".fg(self.accent), " Cancel".fg(self.ui.muted)]);
            }
            let line = match &self.error {
                Some(error) => Line::from(error.as_str()).fg(self.accent),
                None => Line::from(hints),
            };
            line.centered()
                .render(Rect::new(left, panel.bottom() - 1, width, 1), buf);
        }
    }

    fn draw_row(&self, buf: &mut Buffer, row: Rect, index: usize) {
        let selected = index == self.selected;
        let text = Style::default().fg(self.ui.text);
        let muted = text.fg(self.ui.muted);
        let accent = text.fg(self.accent);
        if selected {
            buf.set_style(row, text.bg(self.ui.selected));
        }
        let inset = if row.width >= 8 { 3 } else { 0 };
        let x = row.x + inset;
        let available = usize::from(row.width - inset);
        if let Some(s) = self.sessions.get(index) {
            let label = if self.current.as_ref() == Some(&s.name) {
                "Current"
            } else if s.attached {
                "Attached"
            } else if s.size.is_none() {
                "Saved"
            } else {
                "Detached"
            };
            let dot = if label == "Current" {
                self.accent
            } else if s.attached || s.size.is_none() {
                self.ui.muted
            } else {
                self.available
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
                && let Some((w, h)) = s.size
            {
                end -= 15;
                buf.set_string(end, row.y, format!("{w:>4} × {h:<4}"), muted);
            }
            if selected && inset > 0 {
                buf.set_string(row.x, row.y, " ▸", accent);
            }
            let max = usize::from(end - x);
            let name = s.name.as_str();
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
