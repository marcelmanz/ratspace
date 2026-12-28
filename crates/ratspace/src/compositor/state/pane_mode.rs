//! Modal keyboard movement and resizing in the multiplexer and Space.

use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::layout::Rect;
use smithay::backend::input::Keycode;

use super::{PaneMode, State};
use crate::multiplexer::{MultiplexerAction, PaneId, PaneMove, SplitAxis};

pub(super) struct PaneKeyRepeat {
    pub(super) key_code: Keycode,
    pane: PaneId,
    action: MultiplexerAction,
    next_repeat: Instant,
}

impl State {
    pub(super) fn set_pane_mode(&mut self, mode: Option<PaneMode>) {
        self.pane_mode = mode;
        self.pane_repeat = None;
        self.notice = mode.map(|mode| {
            let label = match mode {
                PaneMode::Move => "Move",
                PaneMode::Resize => "Resize",
            };
            (Instant::now(), label)
        });
        let _ = self.redraw_terminal();
        self.request_redraw();
    }

    pub(super) fn adjust_pane(
        &mut self,
        key_code: Keycode,
        action: MultiplexerAction,
    ) -> Result<()> {
        self.pane_repeat = None;
        let Some(mux) = &self.multiplexer else {
            return Ok(());
        };
        let pane = mux.active_pane_id();
        // One press swaps one tile. Holding a direction nudges free panes continuously.
        let repeatable = self.space.visible
            || mux.pane_is_floating(pane)
            || matches!(
                action,
                MultiplexerAction::ResizeLeft
                    | MultiplexerAction::ResizeRight
                    | MultiplexerAction::ResizeUp
                    | MultiplexerAction::ResizeDown
            );
        if self.pane_mode.is_some() && self.keyboard_repeat_rate > 0 && repeatable {
            self.pane_repeat = Some(PaneKeyRepeat {
                key_code,
                pane,
                action,
                next_repeat: Instant::now() + self.keyboard_repeat_delay,
            });
        }
        self.apply_pane_action(action)
    }

    pub(super) fn repeat_pane_key(&mut self, now: Instant) -> Result<()> {
        let Some(repeat) = &mut self.pane_repeat else {
            return Ok(());
        };
        if !self
            .multiplexer
            .as_ref()
            .is_some_and(|mux| mux.active_pane_id() == repeat.pane)
        {
            self.pane_repeat = None;
        } else if now >= repeat.next_repeat {
            repeat.next_repeat =
                now + Duration::from_secs_f64(1.0 / f64::from(self.keyboard_repeat_rate.max(1)));
            let action = repeat.action;
            self.apply_pane_action(action)?;
        }
        Ok(())
    }

    pub(super) fn apply_pane_action(&mut self, action: MultiplexerAction) -> Result<()> {
        self.apply_layout_action(action, self.space.visible)
    }

    pub(super) fn apply_layout_action(
        &mut self,
        action: MultiplexerAction,
        space: bool,
    ) -> Result<()> {
        use MultiplexerAction::*;
        let (axis, delta) = match action {
            ResizeLeft | MoveLeft => (SplitAxis::LeftRight, -2),
            ResizeRight | MoveRight => (SplitAxis::LeftRight, 2),
            ResizeUp | MoveUp => (SplitAxis::TopBottom, -1),
            ResizeDown | MoveDown => (SplitAxis::TopBottom, 1),
            _ => return Ok(()),
        };
        if matches!(action, MoveLeft | MoveRight | MoveUp | MoveDown) {
            return self.move_focused(axis, delta, space);
        }
        if space {
            let Some(target) = self.space.selected.clone() else {
                return Ok(());
            };
            let Some(item) = self.space.item(&target) else {
                return Ok(());
            };
            let original = (item.width, item.height);
            let (width, height) = match axis {
                SplitAxis::LeftRight => {
                    (item.width.saturating_add_signed(delta).max(8), item.height)
                }
                SplitAxis::TopBottom => {
                    (item.width, item.height.saturating_add_signed(delta).max(4))
                }
            };
            if self.resize_space_item(&target, width, height) {
                self.sync_space_resize(&target, original, (width, height));
                self.update_space_placements(true)?;
                self.request_redraw();
            }
        } else {
            let (cols, rows) = self.terminal_size();
            let area = Rect::new(0, 0, cols, rows);
            if self.multiplexer.as_mut().is_some_and(|mux| {
                let pane = mux.active_pane_id();
                mux.resize_pane(pane, axis, 1, delta, area)
                    || mux.resize_pane(pane, axis, -1, delta, area)
            }) {
                self.pane_animations.clear();
                self.resize_terminal()?;
                self.request_redraw();
            }
        }
        Ok(())
    }

    fn move_focused(&mut self, axis: SplitAxis, delta: i16, space: bool) -> Result<()> {
        if space {
            let Some(target) = self.space.selected.clone() else {
                return Ok(());
            };
            let offset = match axis {
                SplitAxis::LeftRight => (f64::from(delta), 0.0),
                SplitAxis::TopBottom => (0.0, f64::from(delta)),
            };
            if self.move_space_item(&target, offset) {
                self.reorder_space_pane(&target);
                self.update_space_placements(false)?;
                self.request_redraw();
            }
            return Ok(());
        }
        let (cols, rows) = self.terminal_size();
        let Some(mux) = &self.multiplexer else {
            return Ok(());
        };
        let pane = mux.active_pane_id();
        match mux.pane_move(Rect::new(0, 0, cols, rows), axis, delta) {
            Some(PaneMove::Swap(other)) => {
                self.begin_pane_animation();
                if let Some(mux) = &mut self.multiplexer {
                    mux.swap_panes(pane, other);
                }
                self.finish_pane_animation();
                self.resize_terminal()?;
            }
            Some(PaneMove::Float { x, y }) => {
                if let Some(mux) = &mut self.multiplexer {
                    mux.move_floating_pane(pane, x, y);
                }
                self.pane_animations.clear();
                self.update_window_placements();
                self.redraw_terminal()?;
            }
            None => return Ok(()),
        }
        self.request_redraw();
        Ok(())
    }
}
