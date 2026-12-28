//! Shared frame and keyboard hints for the Sessions and Remotes pickers.
use crate::{
    config::{Config, ThemeConfig},
    ui::{self, UiPalette},
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Style, Stylize},
    text::{Line, Span},
    widgets::{Clear, Widget},
};
use std::time::Duration;

pub(crate) struct Panel {
    pub table: Rect,
    pub footer: Rect,
}

pub(crate) struct PickerTheme {
    pub(crate) ui: UiPalette,
    pub(crate) accent: Color,
    pub(crate) available: Color,
    pub(crate) interval: Option<Duration>,
}

impl Default for PickerTheme {
    fn default() -> Self {
        Self::load().expect("valid built-in picker theme")
    }
}

impl PickerTheme {
    pub(crate) fn new(theme: &ThemeConfig) -> anyhow::Result<Self> {
        Ok(Self {
            ui: UiPalette::new(theme)?,
            accent: ui::color(&theme.normal.yellow)?,
            available: ui::color(&theme.normal.green)?,
            interval: theme.space.interval(),
        })
    }

    pub(crate) fn load() -> anyhow::Result<Self> {
        // Keep the picker usable while fixing an invalid configuration.
        Config::load()
            .and_then(|config| PickerTheme::new(&config.theme))
            .or_else(|_| PickerTheme::new(&Config::builtin()?.theme))
    }

    /// Keep a minimum number of rows visible before spending space on decoration.
    pub(crate) fn panel(
        &self,
        buf: &mut Buffer,
        title: &str,
        max_width: u16,
        count: usize,
        selected: usize,
        min_rows: u16,
    ) -> Panel {
        let area = buf.area;
        // Keep short actions and names readable even after a new split.
        let margin = if area.width < 16 { 0 } else { 2 };
        let width = (area.width - margin).min(max_width);
        let left = (area.width - width) / 2;
        let logo = width >= ui::logo_width() && area.height >= 17.max(min_rows + 12);
        let header = if area.height < min_rows + 3 {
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
            .min(count.max(min_rows.into()))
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
            let label = if !logo && usize::from(width) >= title.len() + 14 {
                format!("ratspace / {title}")
            } else {
                title.to_owned()
            };
            let (x, _) = buf.set_stringn(left, y, &label, width as usize, accent.bold());
            let counter = if count > height as usize {
                format!("  {}/{}", selected + 1, count)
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
        Panel {
            table,
            footer: Rect::new(left, panel.bottom().saturating_sub(1), width, footer.min(1)),
        }
    }

    pub(crate) fn hint(
        &self,
        hints: &mut Line<'static>,
        width: u16,
        key: &'static str,
        action: &'static str,
    ) {
        let used = hints.width();
        let gap = if used == 0 {
            ""
        } else if width < 27 {
            " "
        } else {
            "   "
        };
        if used + gap.len() + Span::raw(key).width() + 1 + action.len() <= width as usize {
            hints.push_span(gap);
            hints.push_span(key.fg(self.accent));
            hints.push_span(format!(" {action}").fg(self.ui.muted));
        }
    }
}
