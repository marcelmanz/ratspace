use super::{Rect, State};
use crate::compositor::state::space::Target;
use crate::multiplexer::PaneId;
use smithay::utils::Rectangle;

pub(super) enum Source {
    Screen,
    Tab(PaneId),
    Pane(Target),
    Region(Rect),
}

pub(super) enum Bounds {
    Gone,
    Hidden,
    Visible(Rect),
}

impl Source {
    pub(super) fn bounds(&self, state: &State) -> Bounds {
        use Bounds::*;
        let screen = Rect::from_size(state.output_size.into());
        match self {
            Self::Screen => Visible(screen),
            Self::Region(r) => {
                if screen.contains_rect(*r) {
                    Visible(*r)
                } else {
                    Gone
                }
            }
            Self::Tab(id) => {
                let Some(mux) = &state.multiplexer else {
                    return Gone;
                };
                if mux.active_tab_id() == *id
                    && !state.space.visible
                    && state.space.transition.is_none()
                    && state.tab_transition.is_none()
                {
                    Visible(screen)
                } else if mux.has_tab(*id) {
                    Hidden
                } else {
                    Gone
                }
            }
            Self::Pane(target) => {
                let Some(mux) = &state.multiplexer else {
                    return Gone;
                };
                let id = match target {
                    Target::Terminal(id) => *id,
                    Target::App(surface) => {
                        let Some(id) = state.window_pane_id(surface) else {
                            return Gone;
                        };
                        id
                    }
                };
                if !mux.pane(id).is_some_and(|p| p.is_open()) {
                    return Gone;
                }
                if state.tab_transition.is_some()
                    || state.space.transition.is_some()
                    || state.window_fade.is_some()
                    || !state.pane_animations.is_empty()
                    || state.splash.is_some()
                    || state.capture_target(id) != *target
                {
                    return Hidden;
                }
                if let Some(full) = &state.fullscreen {
                    return if full.pane == id {
                        Visible(screen)
                    } else {
                        Hidden
                    };
                }
                let rect = if state.space.visible {
                    let Some(item) = state.space.item(target) else {
                        return Hidden;
                    };
                    let (x, y, w, h) = state.space.geometry(item);
                    let Some((cw, ch)) = state
                        .terminal_renderer
                        .as_ref()
                        .map(|r| r.cell_pixel_size())
                    else {
                        return Hidden;
                    };
                    Rectangle::new(
                        (
                            ((x.floor() - state.space.x.floor()) * cw as f64) as i32,
                            ((y.floor() - state.space.y.floor()) * ch as f64) as i32,
                        )
                            .into(),
                        (i32::from(w) * cw as i32, i32::from(h) * ch as i32).into(),
                    )
                } else {
                    let Some((p, size)) = state.pane_bounds(id) else {
                        return Hidden;
                    };
                    let Some(output) = &state.output else {
                        return Hidden;
                    };
                    Rectangle::new(p.into(), size)
                        .to_physical_precise_round(output.current_scale().fractional_scale())
                };
                if !rect.is_empty() && screen.contains_rect(rect) {
                    Visible(rect)
                } else {
                    Hidden
                }
            }
        }
    }
}

impl State {
    pub(super) fn capture_target(&self, id: PaneId) -> Target {
        self.focused_window_for_pane(id)
            .map(Target::App)
            .unwrap_or(Target::Terminal(id))
    }
}
