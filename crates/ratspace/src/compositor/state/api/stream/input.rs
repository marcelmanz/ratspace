mod app;
use super::{PaneId, State};
use crossterm::event::{Event, MouseEventKind};

impl State {
    pub(super) fn stream_action(&mut self, n: u64, action: &str) {
        use crate::compositor::state::panes::Split;
        let Some(mux) = self.multiplexer.as_ref() else {
            return;
        };
        let original = mux.active_pane_id();
        let app = self.app_focus.clone();
        let restore = !self.detached();
        if let Some(id) = PaneId::from_external(n)
            && !self.multiplexer.as_mut().unwrap().select_pane_anywhere(id)
        {
            return;
        }
        use crate::multiplexer::MultiplexerAction::*;
        let result = match action {
            "m-left" => self.apply_layout_action(MoveLeft, false),
            "m-right" => self.apply_layout_action(MoveRight, false),
            "m-up" => self.apply_layout_action(MoveUp, false),
            "m-down" => self.apply_layout_action(MoveDown, false),
            "r-left" => self.apply_layout_action(ResizeLeft, false),
            "r-right" => self.apply_layout_action(ResizeRight, false),
            "r-up" => self.apply_layout_action(ResizeUp, false),
            "r-down" => self.apply_layout_action(ResizeDown, false),
            "tab" => self.spawn_tab(None, self.shell_in_active_directory().as_ref()),
            "tab-home" => self.spawn_tab(None, None),
            "split-home" => self.split_active_pane(Split::Shell(None), None),
            "split" | "split-right" | "split-down" => {
                use crate::multiplexer::SplitAxis;
                let axis = match action {
                    "split-right" => Some(SplitAxis::LeftRight),
                    "split-down" => Some(SplitAxis::TopBottom),
                    _ => None,
                };
                self.split_active_pane(
                    Split::Shell(self.shell_in_active_directory().as_ref()),
                    axis,
                )
            }
            "picker" => self.toggle_component("picker"),
            "layout" => self.cycle_layout(),
            _ => Ok(()),
        };
        if let Err(e) = result {
            eprintln!("ratspace: remote action: {e}")
        }
        if restore {
            let _ = self.api_focus_target(original, app);
        }
    }

    pub(super) fn stream_input(&mut self, id: PaneId, event: Event) {
        if let Some(surface) = self.visible_app(id).cloned() {
            self.stream_app(surface, event);
            return;
        }
        let Some(pane) = self.multiplexer.as_mut().and_then(|mux| mux.pane_mut(id)) else {
            return;
        };
        let Some(t) = pane.terminal_mut() else {
            if matches!(event, Event::Key(_) | Event::Mouse(_) | Event::Paste(_)) {
                pane.component_event(event);
            }
            return;
        };
        let bytes = match event {
            Event::Key(key) => crate::terminal::input::encode_key(key, t),
            Event::Paste(text) => {
                let mut bytes = Vec::new();
                fux_vt::keys::encode::paste(
                    &text,
                    t.screen().mode(fux_vt::Mode::BracketedPaste),
                    &mut bytes,
                );
                Some(bytes)
            }
            Event::Mouse(mouse) => {
                use crossterm::event::{KeyModifiers as K, MouseButton as B};
                use fux_vt::keys::{
                    Modifiers,
                    mouse::{MouseAction as A, MouseButton as Button, MouseEvent, ScrollLines},
                };
                let button = |b| match b {
                    B::Left => Button::Left,
                    B::Middle => Button::Middle,
                    B::Right => Button::Right,
                };
                let action = match mouse.kind {
                    MouseEventKind::Down(b) => A::Press(button(b)),
                    MouseEventKind::Up(b) => A::Release(Some(button(b))),
                    MouseEventKind::Drag(b) => A::Motion(Some(button(b))),
                    MouseEventKind::ScrollUp => A::Press(Button::WheelUp),
                    MouseEventKind::ScrollDown => A::Press(Button::WheelDown),
                    _ => return,
                };
                let mods = Modifiers {
                    ctrl: mouse.modifiers.contains(K::CONTROL),
                    alt: mouse.modifiers.contains(K::ALT),
                    shift: mouse.modifiers.contains(K::SHIFT),
                };
                let event = MouseEvent {
                    row: mouse.row,
                    col: mouse.column,
                    action,
                    mods,
                };
                if let Some(chunks) = t.screen().encode_mouse(event, ScrollLines::new(3).unwrap()) {
                    let bytes: Vec<_> = chunks.flatten().collect();
                    let _ = pane.write_to_shell(&bytes);
                    return;
                }
                match mouse.kind {
                    MouseEventKind::ScrollUp => t.scroll(3),
                    MouseEventKind::ScrollDown => t.scroll(-3),
                    _ => return,
                }
                self.queue_terminal_redraw();
                return;
            }
            _ => None,
        };
        if let Some(bytes) = bytes {
            t.scroll_to_bottom();
            let _ = pane.write_to_shell(&bytes);
        }
    }
}
