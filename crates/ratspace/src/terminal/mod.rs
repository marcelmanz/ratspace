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
    scroll_offset: usize,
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
            scroll_offset: 0,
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
        let mut sink = ReplySink::default();
        let mut remaining = bytes;
        while let Some(end) = self.statuses.scan(remaining) {
            self.emulator.process_all(&remaining[..end], &mut sink);
            sink.reply(status::REPLY);
            remaining = &remaining[end..];
        }
        self.emulator.process_all(remaining, &mut sink);
        if sink.copied.is_some() {
            self.copied = sink.copied;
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
        Ok(sink.replies)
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
struct ReplySink {
    replies: Vec<u8>,
    copied: Option<copy::Copied>,
}

impl Sink for ReplySink {
    fn reply(&mut self, bytes: &[u8]) {
        self.replies.extend_from_slice(bytes);
    }

    fn event(&mut self, event: Event<'_>) {
        let Event::Clipboard { selection, data } = event else {
            return;
        };
        if let Some(copied) = copy::decode(selection, data) {
            self.copied = Some(copied);
        }
    }
}
