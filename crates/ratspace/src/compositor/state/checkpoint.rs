//! Bridge between the compositor's live workspace and the durable session format.
use super::State;
use crate::session::store::{self, Desktop, Save};
use anyhow::{Context, Result};
use std::time::Instant;

impl State {
    pub(in crate::compositor) fn restore_desktop(&mut self, saved: Desktop) -> Result<bool> {
        let Some(layout) = saved.layout else {
            return Ok(false);
        };
        self.terminal_renderer
            .as_mut()
            .context("missing renderer")?
            .set_font_size(saved.space.grid_font.unwrap_or(saved.font))?;
        self.multiplexer = Some(layout.restore(&self.host, self.terminal_size(), |rect| {
            self.pane_style.inner_area(rect)
        })?);
        self.resize_terminal()?;
        self.restore_space(saved.space, saved.font)?;
        self.request_redraw();
        Ok(true)
    }

    pub(in crate::compositor) fn checkpoint_due(&mut self) -> Result<Option<Instant>> {
        let due = self.checkpoints.as_ref().and_then(|w| w.due);
        if due.is_some_and(|when| when <= Instant::now()) {
            self.save_desktop(Save::Automatic)?;
            return Ok(self.checkpoints.as_ref().and_then(|w| w.due));
        }
        Ok(due)
    }

    pub(super) fn schedule_save(&mut self) {
        if let Some(writer) = &mut self.checkpoints {
            writer.schedule();
        }
    }

    pub(in crate::compositor) fn save_desktop(&mut self, save: Save) -> Result<()> {
        let font = self
            .terminal_renderer
            .as_ref()
            .context("missing renderer")?
            .font_size();
        let desktop = Desktop {
            version: store::VERSION,
            size: self.output_size,
            font: if self.space.visible {
                self.space.mux_font_size
            } else {
                font
            },
            layout: self.multiplexer.as_ref().and_then(|mux| mux.save_layout()),
            space: self.save_space(font),
        };
        self.checkpoints
            .as_mut()
            .context("only named sessions can be saved")?
            .submit(desktop, save)
    }
}
