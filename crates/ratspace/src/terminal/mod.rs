pub(crate) mod buffer;
pub(crate) mod copy;

pub mod input;
pub(crate) mod links;
pub mod pty;
pub(crate) mod selection;
pub(crate) mod status;
pub(crate) mod vi;

use anyhow::{Context, Result};
use fux_vt::{Event, Parser, Screen, Sink, Size, keys::encode::KeyMode};

/// Emulates the VT screen used by the shell running in Ratspace.
pub struct Terminal {
    emulator: Parser,
    pub(crate) revision: u64,
    pub(crate) statuses: status::Statuses,
    pub(crate) selection: Option<selection::Selection>,
    urls: std::cell::RefCell<links::Index>,
    pub(crate) hovered_link: Option<links::WebId>,
    scroll_offset: usize,
    reported_focus: Option<bool>,
    alerts: Alerts,
    vi: Option<Box<vi::Vi>>,
    copied: Option<copy::Copied>,
}

impl Terminal {
    /// Creates an empty VT screen with the given column and row counts.
    pub fn new(cols: u16, rows: u16) -> Result<Self> {
        let size = Size::new(rows.max(1), cols.max(1)).context("make terminal size")?;
        // Keep existing shell output when a larger font leaves fewer columns.
        // Full-screen applications redraw their own alternate screen.
        let options = fux_vt::Options::default()
            .with(fux_vt::Feature::Reflow)
            .with(fux_vt::Feature::Hyperlinks)
            .with(fux_vt::Feature::Events)
            // Let applications negotiate modified keys with the per-pane encoder.
            .with(fux_vt::Feature::KittyKeyboard);
        let emulator = Parser::with_options(size, 8 * 1024 * 1024, options)
            .context("create terminal emulator")?;
        Ok(Self {
            emulator,
            revision: 0,
            statuses: status::Statuses::default(),
            selection: None,
            urls: Default::default(),
            hovered_link: None,
            scroll_offset: 0,
            reported_focus: None,
            alerts: Alerts::default(),
            vi: None,
            copied: None,
        })
    }

    /// Returns the current emulated screen for rendering.
    pub fn screen(&self) -> &Screen {
        self.emulator.screen()
    }

    pub(crate) fn scroll_offset(&self) -> usize {
        self.scroll_offset.min(self.screen().history_len())
    }

    pub(crate) fn scroll(&mut self, lines: isize) {
        self.selection = None;
        self.scroll_offset = self
            .scroll_offset
            .saturating_add_signed(lines)
            .min(self.screen().history_len());
        if let Some(vi) = &mut self.vi {
            vi.clamp_to_view(self.emulator.screen(), self.scroll_offset);
        }
    }

    pub(crate) fn scroll_to_bottom(&mut self) -> bool {
        let selected = self.selection.take().is_some();
        std::mem::take(&mut self.scroll_offset) != 0 || selected
    }

    /// Parses shell output and returns any terminal query replies.
    pub fn process_output(&mut self, bytes: &[u8]) -> Result<Vec<u8>> {
        self.revision = self.revision.wrapping_add(1);
        let mark = self.screen().mark();
        let history_before = self.screen().history_numbers();
        let mut sink = ReplySink {
            replies: Vec::new(),
            alerts: &mut self.alerts,
            copied: None,
        };
        let mut remaining = bytes;
        while let Some(end) = self.statuses.scan(remaining) {
            self.emulator.process_all(&remaining[..end], &mut sink);
            sink.reply(status::REPLY);
            remaining = &remaining[end..];
        }
        self.emulator.process_all(remaining, &mut sink);
        let replies = sink.replies;
        if sink.copied.is_some() {
            self.copied = sink.copied;
        }
        if !self.screen().mode(fux_vt::Mode::FocusReporting) {
            self.reported_focus = None;
        }
        if self.screen().full_refresh_since(mark) && self.scroll_offset() == 0 {
            self.selection = None;
        }
        if self.scroll_offset > 0 || self.vi.is_some() {
            let added = self
                .screen()
                .history_numbers()
                .end
                .saturating_sub(history_before.end) as usize;
            self.scroll_offset = self
                .scroll_offset
                .saturating_add(added)
                .min(self.screen().history_len());
        }
        if let Some(vi) = &mut self.vi {
            let screen = self.emulator.screen();
            let lost = screen
                .history_numbers()
                .start
                .saturating_sub(history_before.start);
            vi.output(screen, self.scroll_offset, lost as usize);
        }
        Ok(replies)
    }

    pub(crate) fn focus_change(&mut self, focused: bool) -> Option<&'static [u8]> {
        if self.reported_focus == Some(focused) {
            return None;
        }
        let bytes = self.screen().focus_report(focused)?;
        self.reported_focus = Some(focused);
        Some(bytes)
    }

    pub(crate) fn take_alerts(&mut self, focused: bool) -> Vec<String> {
        let alerts = &mut self.alerts;
        if std::mem::take(&mut alerts.bell)
            && !focused
            && alerts.messages.is_empty()
            && alerts.last_bell.is_none_or(|t| t.elapsed().as_secs() >= 2)
        {
            alerts.last_bell = Some(std::time::Instant::now());
            alerts.messages.push("Terminal bell".into());
        }
        std::mem::take(&mut alerts.messages)
    }

    pub(crate) fn take_copied(&mut self) -> Option<copy::Copied> {
        self.copied.take()
    }

    /// Resizes the VT screen and returns an optional in-band resize report.
    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<Option<Vec<u8>>> {
        let size = Size::new(rows.max(1), cols.max(1)).context("make terminal size")?;
        let resized = size != self.screen().size();
        if resized {
            self.selection = None;
        }
        self.emulator
            .resize(size)
            .context("resize terminal emulator")?;
        if resized && let Some(vi) = &mut self.vi {
            let screen = self.emulator.screen();
            self.scroll_offset = self.scroll_offset.min(screen.history_len());
            vi.resized(screen, self.scroll_offset);
        }
        Ok(self.emulator.resize_report())
    }

    /// Returns the key encoding mode requested by the running program.
    pub fn key_mode(&self) -> KeyMode {
        self.emulator.screen().key_mode()
    }
}

#[derive(Default)]
struct Alerts {
    bell: bool,
    last_bell: Option<std::time::Instant>,
    messages: Vec<String>,
}

struct ReplySink<'a> {
    alerts: &'a mut Alerts,
    replies: Vec<u8>,
    copied: Option<copy::Copied>,
}

impl Sink for ReplySink<'_> {
    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Clipboard { selection, data } => {
                if let Some(copied) = copy::decode(selection, data) {
                    self.copied = Some(copied);
                }
            }
            Event::Bell => self.alerts.bell = true,
            // Bound a burst from an untrusted PTY. fux-vt already distinguishes
            // OSC terminators and progress reports from user notifications.
            Event::Notification(text) if self.alerts.messages.len() < 8 => {
                let text = crate::notifications::clean(&String::from_utf8_lossy(text.bytes), 1024);
                if !text.is_empty() {
                    self.alerts.messages.push(text);
                }
            }
            _ => {}
        }
    }

    fn reply(&mut self, bytes: &[u8]) {
        self.replies.extend_from_slice(bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alerts_are_distinct_from_progress_and_string_terminators() {
        let mut t = Terminal::new(30, 10).unwrap();
        for byte in b"\x1b]0;title\x07\x1b]9;4;1;22\x07\x1b]9;Done\x1b\\\x1b]777;notify;Tool;Ready\x07\x1b]99;;Review\x07" {
            t.process_output(&[*byte]).unwrap();
        }
        assert_eq!(t.take_alerts(false), ["Done", "Tool;Ready", "Review"]);
        assert_eq!(t.statuses.current().unwrap().progress, Some(22));
        t.process_output(b"\x07").unwrap();
        assert!(t.take_alerts(true).is_empty());
        t.process_output(b"\x07\x07").unwrap();
        assert_eq!(t.take_alerts(false), ["Terminal bell"]);
        t.process_output(b"\x07").unwrap();
        assert!(t.take_alerts(false).is_empty());
    }

    #[test]
    fn focus_only_reports_transitions_while_requested() {
        let mut t = Terminal::new(30, 10).unwrap();
        assert_eq!(t.focus_change(true), None);
        t.process_output(b"\x1b[?1004h").unwrap();
        assert_eq!(t.focus_change(false), Some(&b"\x1b[O"[..]));
        assert_eq!(t.focus_change(false), None);
        assert_eq!(t.focus_change(true), Some(&b"\x1b[I"[..]));
        t.process_output(b"\x1b[?1004l").unwrap();
        assert_eq!(t.focus_change(false), None);
    }
}
