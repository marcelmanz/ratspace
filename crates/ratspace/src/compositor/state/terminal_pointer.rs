//! Mouse and touchpad input for terminal panes.
use super::{State, space::Target, touchpad};
use crate::{
    multiplexer::{Pane, PaneId},
    terminal::{
        links::{FileReference, WebId},
        selection::Selection,
    },
};
use fux_vt::keys::{
    Modifiers,
    mouse::{MouseAction, MouseButton, MouseEvent, ScrollLines},
};
use smithay::backend::input::{Axis, InputBackend, PointerAxisEvent};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScrollUnit {
    Row,
    Report,
    Wheel,
}

/// Accumulate sub-row deltas only within the same pane and input mode.
#[derive(Default)]
pub(super) struct Scroll {
    target: Option<(PaneId, ScrollUnit)>,
    remainder: f64,
}

impl Scroll {
    fn steps(&mut self, id: PaneId, unit: ScrollUnit, delta: f64) -> i32 {
        if self.target != Some((id, unit)) || self.remainder.signum() != delta.signum() {
            self.target = Some((id, unit));
            self.remainder = 0.0;
        }
        let total = self.remainder + delta;
        self.remainder = total.fract();
        let limit = if unit == ScrollUnit::Row { 60.0 } else { 20.0 };
        total.trunc().clamp(-limit, limit) as i32
    }
}

#[derive(PartialEq, Eq)]
enum Link {
    Web(WebId, String),
    File(FileReference),
}

fn link_at(pane: &Pane, row: u16, col: u16) -> Option<Link> {
    let terminal = pane.terminal()?;
    if let Some((id, uri)) = terminal.web_link(row, col) {
        return Some(Link::Web(id, uri));
    }
    terminal
        .file_reference(row, col, pane.working_directory().as_deref())
        .map(Link::File)
}

pub(super) struct Drag {
    pub(super) id: PaneId,
    anchor: (u16, u16),
    link: Option<Link>,
}

impl State {
    pub(super) fn link_modifier(&self) -> bool {
        self.seat.get_keyboard().is_some_and(|keyboard| {
            let mods = keyboard.modifier_state();
            mods.shift || mods.ctrl
        })
    }

    // Hover never resolves paths or runs an opener. Change the frame only when
    // entering or leaving a link, not for each pixel crossed inside its label.
    pub(super) fn update_link_hover(&mut self, position: Option<(PaneId, u16, u16)>) -> bool {
        let next = position.and_then(|(id, row, col)| {
            let terminal = self.multiplexer.as_ref()?.pane(id)?.terminal()?;
            terminal.web_id(row, col).map(|key| (id, key))
        });
        let Some(mux) = self.multiplexer.as_mut() else {
            return self.hovered_terminal.take().is_some();
        };
        if let Some(old) = self.hovered_terminal
            && let Some(t) = mux.pane_mut(old).and_then(Pane::terminal_mut)
        {
            if t.hovered_link.map(|key| (old, key)) == next {
                return false;
            }
            t.hovered_link = None;
        } else if next.is_none() {
            return self.hovered_terminal.take().is_some();
        }
        self.hovered_terminal = next.map(|(id, _)| id);
        if let Some((id, key)) = next
            && let Some(t) = mux.pane_mut(id).and_then(Pane::terminal_mut)
        {
            t.hovered_link = Some(key);
        }
        true
    }

    pub(super) fn refresh_link_hover(&mut self) -> bool {
        let position = self
            .pointer_location
            .filter(|_| {
                self.dragged_pane.is_none()
                    && self.resize_drag.is_none()
                    && self.space.drag.is_none()
                    && self.space.wire.is_none()
                    && self.space.snapshots.is_none()
                    && self.splash.is_none()
                    && !self.terminal_grabbed()
            })
            .and_then(|location| self.terminal_pointer_position(location));
        self.update_link_hover(position)
    }

    pub(super) fn terminal_grabbed(&self) -> bool {
        self.terminal_mouse_button.is_some() || self.selecting.is_some()
    }

    pub(super) fn finish_selection(&mut self) -> bool {
        let Some(drag) = self.selecting.take() else {
            return false;
        };
        self.space.pointer_to_app.remove(&0x110);
        if self.refresh_link_hover() {
            self.queue_terminal_redraw();
        }
        // Only a release on the original cell and link can activate it. Output
        // may have scrolled or replaced the target since the button went down.
        if let Some(link) = drag.link
            && let Some(location) = self.pointer_location
            && let Some((id, row, col)) = self.terminal_pointer_position(location)
            && id == drag.id
            && (row, col) == drag.anchor
            && let Some(pane) = self.multiplexer.as_ref().and_then(|mux| mux.pane(id))
        {
            if link_at(pane, row, col).as_ref() != Some(&link) {
                return true;
            }
            match &link {
                Link::Web(_, uri) => self.host.open_web_link(id, uri),
                Link::File(file) => {
                    let launch = crate::components::Launch {
                        name: "explorer",
                        scope: Default::default(),
                        file: Some(&file.path),
                        position: file.position,
                        confirm: false,
                    };
                    match self.open_component_for_pane(launch, id) {
                        Ok(_) => self.schedule_save(),
                        Err(error) => {
                            eprintln!("ratspace: open file in Explorer: {}", error.message);
                            self.notice =
                                Some((std::time::Instant::now(), "Could not open Explorer"));
                            self.request_redraw();
                        }
                    }
                }
            }
        }
        true
    }

    fn set_selection(&mut self, id: PaneId, selection: Option<Selection>) {
        let Some(pane) = self.multiplexer.as_mut().and_then(|mux| mux.pane_mut(id)) else {
            return;
        };
        let Some(terminal) = pane.terminal_mut() else {
            return;
        };
        if terminal.selection == selection {
            return;
        }
        terminal.selection = selection;
        if let Err(error) = self.redraw_terminal() {
            self.stop_with_error(error.context("draw terminal selection"));
        }
        self.request_redraw();
    }

    fn terminal_pointer_position(&self, location: (f64, f64)) -> Option<(PaneId, u16, u16)> {
        if self.selecting.is_none() && self.surface_at_pointer(location).is_some() {
            return None;
        }
        if self.space.visible && self.fullscreen.is_none() {
            let (px, py) = self.space_point(location);
            let id = if let Some(drag) = &self.selecting {
                drag.id
            } else {
                let Target::Terminal(id) =
                    self.space
                        .at(px, py, &self.window_panes, &self.terminal_visible_panes)?
                else {
                    return None;
                };
                id
            };
            let item = self.space.item(&Target::Terminal(id))?;
            let (x, y, width, height) = self.space.geometry(item);
            let (inset_x, inset_y, content_width, content_height) =
                self.pane_style.space_content(width, height);
            return self.pane_cell(
                id,
                (
                    px - x.floor() - f64::from(inset_x),
                    py - y.floor() - f64::from(inset_y),
                ),
                (content_width, content_height),
            );
        }
        let size = self.desktop.output_geometry(self.output.as_ref()?)?.size;
        if size.w <= 0 || size.h <= 0 {
            return None;
        }
        let (cols, rows) = self.terminal_size();
        let col = location.0 / f64::from(size.w) * f64::from(cols);
        let row = location.1 / f64::from(size.h) * f64::from(rows);
        if let Some(full) = &self.fullscreen {
            full.app.is_none().then_some(())?;
            return self.pane_cell(full.pane, (col, row), (cols, rows));
        }
        // A floating header must not pass clicks through to a pane behind it.
        let (id, frame) = self
            .pane_arrangement()
            .into_iter()
            .rev()
            .find(|(id, area)| {
                if let Some(drag) = &self.selecting {
                    drag.id == *id
                } else {
                    area.contains((col as u16, row as u16).into())
                }
            })?;
        let area = self.pane_style.inner_area(frame);
        self.pane_cell(
            id,
            (col - f64::from(area.x), row - f64::from(area.y)),
            (area.width, area.height),
        )
    }

    fn pane_cell(
        &self,
        id: PaneId,
        (x, y): (f64, f64),
        (width, height): (u16, u16),
    ) -> Option<(PaneId, u16, u16)> {
        if width == 0 || height == 0 {
            return None;
        }
        if let Some(drag) = &self.selecting {
            if drag.id != id {
                return None;
            }
        } else if x < 0.0 || y < 0.0 || x >= f64::from(width) || y >= f64::from(height) {
            return None;
        }
        let pane = self.multiplexer.as_ref()?.pane(id)?;
        let (cols, rows) =
            if self.fullscreen.is_none() && pane.font_scale * self.space.text_scale() == 1.0 {
                (width, height)
            } else {
                pane.size()
            };
        let col = local_cell(x, width, cols);
        let row = local_cell(y, height, rows);
        Some((id, row, col))
    }

    fn terminal_mouse_event(
        &mut self,
        id: PaneId,
        row: u16,
        col: u16,
        action: MouseAction,
    ) -> bool {
        let modifiers = self
            .seat
            .get_keyboard()
            .expect("keyboard was created")
            .modifier_state();
        if let Some(pane) = self.multiplexer.as_ref().and_then(|mux| mux.pane(id))
            && pane.component_name().is_some()
        {
            use crossterm::event::{Event, MouseButton as Button, MouseEventKind as Kind};
            let button = |b| match b {
                MouseButton::Middle => Button::Middle,
                MouseButton::Right => Button::Right,
                _ => Button::Left,
            };
            let kind = match action {
                MouseAction::Press(MouseButton::WheelUp) => Kind::ScrollUp,
                MouseAction::Press(MouseButton::WheelDown) => Kind::ScrollDown,
                MouseAction::Press(b) => Kind::Down(button(b)),
                MouseAction::Release(Some(b)) => Kind::Up(button(b)),
                MouseAction::Motion(Some(b)) => Kind::Drag(button(b)),
                _ => Kind::Moved,
            };
            return pane.component_event(Event::Mouse(crossterm::event::MouseEvent {
                kind,
                column: col,
                row,
                modifiers: super::compositor_input::held_modifiers(&modifiers),
            }));
        }
        let event = MouseEvent {
            action,
            row,
            col,
            mods: Modifiers {
                ctrl: modifiers.ctrl,
                alt: modifiers.alt,
                shift: modifiers.shift,
            },
        };
        let bytes: Option<Vec<u8>> = self
            .multiplexer
            .as_ref()
            .and_then(|mux| mux.pane(id))
            .and_then(|pane| {
                let terminal = pane.terminal()?;
                if terminal.vi_active() {
                    return None;
                }
                terminal
                    .screen()
                    .encode_mouse(event, ScrollLines::new(3).unwrap())
            })
            .map(|chunks| chunks.flatten().collect());
        let Some(bytes) = bytes else { return false };
        if let Some(pane) = self.multiplexer.as_mut().and_then(|mux| mux.pane_mut(id))
            && let Err(error) = pane.write_to_shell(&bytes)
        {
            self.stop_with_error(error.context("send mouse input to terminal"));
        }
        true
    }

    pub(super) fn terminal_pointer_button(&mut self, button: u32, pressed: bool) -> bool {
        let button = match button {
            0x110 => MouseButton::Left,
            0x111 => MouseButton::Right,
            0x112 => MouseButton::Middle,
            _ => return false,
        };
        if !pressed
            && let Some((id, held, row, col)) = self.terminal_mouse_button
            && held == button
        {
            self.terminal_mouse_button = None;
            self.terminal_mouse_event(id, row, col, MouseAction::Release(Some(button)));
            return true;
        }
        if !pressed {
            return false;
        }
        let Some((id, row, col)) = self
            .pointer_location
            .and_then(|p| self.terminal_pointer_position(p))
        else {
            return false;
        };
        let modifiers = self
            .seat
            .get_keyboard()
            .expect("keyboard was created")
            .modifier_state();
        let pane = self.multiplexer.as_ref().and_then(|mux| mux.pane(id));
        let link = if button == MouseButton::Left && (modifiers.shift || modifiers.ctrl) {
            pane.and_then(|p| link_at(p, row, col))
        } else {
            None
        };
        let force_select = button == MouseButton::Left && modifiers.shift;
        let component = pane.is_some_and(|p| p.component_name().is_some());
        if link.is_none()
            && (component || !force_select)
            && self.terminal_mouse_event(id, row, col, MouseAction::Press(button))
        {
            self.terminal_mouse_button = Some((id, button, row, col));
            return true;
        }
        if button == MouseButton::Left {
            self.selecting = Some(Drag {
                id,
                anchor: (row, col),
                link,
            });
            self.set_selection(id, None);
            return true;
        }
        false
    }

    pub(super) fn terminal_pointer_motion(&mut self, location: (f64, f64)) {
        let position = self.terminal_pointer_position(location);
        if self.update_link_hover(position.filter(|_| !self.terminal_grabbed())) {
            self.queue_terminal_redraw();
        }
        if let Some(drag) = &mut self.selecting {
            if let Some((id, row, col)) = position {
                if drag.link.is_some() && drag.anchor == (row, col) {
                    return;
                }
                drag.link = None;
                let anchor = drag.anchor;
                self.set_selection(id, Some(Selection::new(anchor, (row, col))));
            }
            return;
        }
        if let Some((id, button, old_row, old_col)) = self.terminal_mouse_button {
            let (row, col) = position
                .filter(|(pane, _, _)| *pane == id)
                .map(|(_, row, col)| (row, col))
                .unwrap_or((old_row, old_col));
            if (row, col) != (old_row, old_col) {
                self.terminal_mouse_button = Some((id, button, row, col));
                self.terminal_mouse_event(id, row, col, MouseAction::Motion(Some(button)));
            }
        } else if let Some((id, row, col)) = position
            && (!self.space.visible || self.space.focus == Some(Target::Terminal(id)))
        {
            self.terminal_mouse_event(id, row, col, MouseAction::Motion(None));
        }
    }

    pub(super) fn scroll_terminal<I: InputBackend>(
        &mut self,
        location: (f64, f64),
        event: &impl PointerAxisEvent<I>,
    ) -> bool {
        let wheel = event.amount_v120(Axis::Vertical);
        let pixels = event.amount(Axis::Vertical).unwrap_or_default();
        if wheel.unwrap_or(pixels) == 0.0 {
            return false;
        }
        let Some((id, row, col)) = self.terminal_pointer_position(location) else {
            return false;
        };
        if self.space.visible && self.space.focus != Some(Target::Terminal(id)) {
            return false;
        }
        let smooth = wheel.is_none() && touchpad::continuous(event.source());
        let rows = smooth
            && self
                .multiplexer
                .as_ref()
                .and_then(|mux| mux.pane(id))
                .and_then(|pane| pane.terminal())
                .is_some_and(|terminal| {
                    let screen = terminal.screen();
                    terminal.vi_active()
                        || screen.mouse_protocol_mode() == fux_vt::MouseProtocolMode::None
                            && !(screen.mode(fux_vt::Mode::AlternateScroll)
                                && screen.mode(fux_vt::Mode::AlternateScreenSaveCursor))
                });
        // Scrollback can move one row at a time. TUIs and components consume
        // whole wheel events, each of which can move several rows.
        let (unit, delta) = if rows {
            (ScrollUnit::Row, pixels * self.touchpad_scroll_speed / 8.0)
        } else if smooth {
            (
                ScrollUnit::Report,
                pixels * self.touchpad_scroll_speed / 16.0,
            )
        } else {
            (
                ScrollUnit::Wheel,
                wheel.map_or(pixels / 24.0, |ticks| ticks / 120.0),
            )
        };
        let steps = self.terminal_scroll.steps(id, unit, delta);
        if steps == 0 {
            return true;
        }
        let button = if steps < 0 {
            MouseButton::WheelUp
        } else {
            MouseButton::WheelDown
        };
        if !rows && self.terminal_mouse_event(id, row, col, MouseAction::Press(button)) {
            for _ in 1..steps.unsigned_abs() {
                self.terminal_mouse_event(id, row, col, MouseAction::Press(button));
            }
        } else if let Some(terminal) = self
            .multiplexer
            .as_mut()
            .and_then(|mux| mux.pane_mut(id))
            .and_then(|pane| pane.terminal_mut())
        {
            let before = terminal.scroll_offset();
            let selected = terminal.selection.is_some();
            terminal.scroll(-(steps as isize) * if rows { 1 } else { 3 });
            if before != terminal.scroll_offset() || selected {
                self.refresh_link_hover();
                self.queue_terminal_redraw();
            }
        }
        true
    }
}

/// Keep the fractional position until after mapping to the pane's text grid.
fn local_cell(position: f64, extent: u16, cells: u16) -> u16 {
    ((position * f64::from(cells) / f64::from(extent)) as u16).min(cells.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_accumulates_only_for_the_same_pane_direction_and_unit() {
        use ScrollUnit::*;
        let id = PaneId::first();
        let other = PaneId::from_external(2).unwrap();
        let mut scroll = Scroll::default();
        assert_eq!(scroll.steps(id, Row, 0.75), 0);
        assert_eq!(scroll.steps(id, Row, 0.75), 1);
        assert_eq!(scroll.steps(id, Row, -1.5), -1);
        assert_eq!(scroll.steps(other, Row, -0.75), 0);
        assert_eq!(scroll.steps(other, Report, -0.75), 0);
        assert_eq!(scroll.steps(other, Wheel, -0.75), 0);
        assert_eq!(scroll.steps(other, Wheel, -500.0), -20);
        assert_eq!(scroll.steps(other, Wheel, -1.0), -1);
    }

    #[test]
    fn mouse_tracks_local_text_and_clamps_selection_at_both_edges() {
        assert_eq!(local_cell(0.75, 40, 80), 1);
        assert_eq!(local_cell(20.5, 40, 20), 10);
        assert_eq!(local_cell(-1.0, 40, 20), 0);
        assert_eq!(local_cell(41.0, 40, 20), 19);
    }
}
