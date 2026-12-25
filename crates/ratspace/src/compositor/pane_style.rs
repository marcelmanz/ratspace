use anyhow::{Context, Result};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Style},
    widgets::{Block, BorderType, Borders, Widget},
};

use crate::config::{PaneBorder, PaneStyleConfig};

/// Draws pane borders and computes the content rectangle inside them.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct PaneStyle {
    border: Option<BorderType>,
    active_border_color: Color,
    inactive_border_color: Color,
}

impl PaneStyle {
    /// Builds validated pane styling from the user's configuration.
    pub(super) fn new(config: &PaneStyleConfig) -> Result<Self> {
        let border = match config.border {
            PaneBorder::None => None,
            PaneBorder::Plain => Some(BorderType::Plain),
            PaneBorder::Rounded => Some(BorderType::Rounded),
            PaneBorder::Double => Some(BorderType::Double),
            PaneBorder::Thick => Some(BorderType::Thick),
        };

        Ok(Self {
            border,
            active_border_color: Self::parse_color(&config.active_border_color)
                .context("parse compositor.style.active_border_color")?,
            inactive_border_color: Self::parse_color(&config.inactive_border_color)
                .context("parse compositor.style.inactive_border_color")?,
        })
    }

    /// Returns the terminal and application area inside the pane frame.
    pub(super) fn inner_area(self, area: Rect) -> Rect {
        // Use the top border for the title. Even borderless panes keep a
        // header, unless that would consume the last row of terminal content.
        let side = u16::from(self.has_border(area));
        let top = u16::from(area.height > 1);
        Rect::new(
            area.x.saturating_add(side),
            area.y.saturating_add(top),
            area.width.saturating_sub(2 * side),
            area.height.saturating_sub(top + side),
        )
    }

    /// Creates a pane frame widget with the selected focus color.
    pub(super) fn frame(self, active: bool, grabbed: bool) -> PaneFrame {
        PaneFrame {
            style: self,
            active,
            grabbed,
        }
    }

    /// Space keeps a draggable header even when pane borders are disabled.
    pub(super) fn space_content(self, width: u16, height: u16) -> (u16, u16, u16, u16) {
        let side = u16::from(self.border.is_some());
        (
            side,
            1,
            width.saturating_sub(side * 2),
            height.saturating_sub(1 + side),
        )
    }

    pub(super) fn space_frame(
        self,
        active: bool,
    ) -> Option<(ratatui::symbols::border::Set<'static>, Style)> {
        let border = self.border?;
        Some((
            border.to_border_set(),
            Style::default().fg(self.border_color(active)),
        ))
    }

    pub(super) fn rounded_border(self, active: bool) -> Option<Color> {
        (self.border == Some(BorderType::Rounded)).then(|| self.border_color(active))
    }

    fn border_color(self, active: bool) -> Color {
        if active {
            self.active_border_color
        } else {
            self.inactive_border_color
        }
    }

    /// Returns a border when the pane is large enough to frame.
    fn frame_border(self, area: Rect) -> Option<BorderType> {
        self.border.filter(|_| area.width >= 3 && area.height >= 3)
    }

    pub(super) fn has_border(self, area: Rect) -> bool {
        self.frame_border(area).is_some()
    }

    /// Parses one configured color string.
    fn parse_color(value: &str) -> Result<Color> {
        value
            .parse()
            .with_context(|| format!("invalid color {value}"))
    }
}

/// Draws one pane's border as a Ratatui widget.
#[derive(Clone, Copy)]
pub(super) struct PaneFrame {
    style: PaneStyle,
    active: bool,
    grabbed: bool,
}

impl Widget for PaneFrame {
    fn render(self, area: Rect, buffer: &mut Buffer) {
        let Some(border) = self.style.frame_border(area) else {
            return;
        };
        let color = self.style.border_color(self.active || self.grabbed);
        Block::default()
            .borders(Borders::ALL)
            .border_type(border)
            .border_style(Style::default().fg(color))
            .render(area, buffer);
    }
}

#[cfg(test)]
mod tests {
    use super::PaneStyle;
    use crate::config::{PaneBorder, PaneStyleConfig};
    use ratatui::{layout::Rect, style::Color, symbols::border};

    #[test]
    fn space_content_keeps_only_the_header_without_a_border() {
        let config = PaneStyleConfig {
            border: PaneBorder::None,
            ..PaneStyleConfig::default()
        };
        let style = PaneStyle::new(&config).unwrap();
        assert_eq!(
            style.inner_area(Rect::new(0, 0, 40, 20)),
            Rect::new(0, 1, 40, 19)
        );
        assert_eq!(
            style.inner_area(Rect::new(0, 4, 40, 1)),
            Rect::new(0, 4, 40, 1)
        );
        assert_eq!(style.space_content(40, 20), (0, 1, 40, 19));
        assert!(style.space_frame(true).is_none());
        assert!(!style.has_border(Rect::new(0, 0, 40, 20)));
    }

    #[test]
    fn space_frame_uses_the_configured_symbols_and_colors() {
        for (kind, expected) in [
            (PaneBorder::Plain, border::PLAIN),
            (PaneBorder::Rounded, border::ROUNDED),
            (PaneBorder::Double, border::DOUBLE),
            (PaneBorder::Thick, border::THICK),
        ] {
            let config = PaneStyleConfig {
                border: kind,
                active_border_color: "#123456".into(),
                inactive_border_color: "#654321".into(),
            };
            let style = PaneStyle::new(&config).unwrap();
            let (symbols, active) = style.space_frame(true).unwrap();
            assert_eq!(symbols, expected);
            assert_eq!(active.fg, Some(Color::Rgb(0x12, 0x34, 0x56)));
            assert_eq!(
                style.space_frame(false).unwrap().1.fg,
                Some(Color::Rgb(0x65, 0x43, 0x21))
            );
            assert_eq!(
                style.inner_area(Rect::new(0, 0, 40, 20)),
                Rect::new(1, 1, 38, 18)
            );
            assert_eq!(style.space_content(40, 20), (1, 1, 38, 18));
            assert!(style.has_border(Rect::new(0, 0, 40, 20)));
            assert!(!style.has_border(Rect::new(0, 0, 2, 2)));
        }
    }
}
