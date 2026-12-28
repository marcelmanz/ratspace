use super::{Capture, Grant, Rect, Source, State, source::Bounds};
use crate::session::wire::Pointer;
use ratatui::{
    buffer::Buffer,
    layout::Rect as Cells,
    style::{Color, Style},
    widgets::{Block, Widget},
};
use ratatui_smithay::RatatuiSmithay;
use smithay::{
    backend::renderer::element::memory::MemoryRenderBuffer,
    input::pointer::CursorIcon,
    reexports::{
        calloop::{Interest, LoopHandle, Mode, PostAction, generic::Generic},
        wayland_server::{Resource, backend::ClientId},
    },
};
use std::{io::Write, net::Shutdown, os::unix::net::UnixStream, sync::Arc, time::Instant};

const ITEMS: [&str; 4] = [
    "Entire screen",
    "Current tab",
    "Pick a pane area",
    "Draw a region",
];
const FIRST: i32 = 3;
type Point = (i32, i32);
enum Step {
    Menu,
    Pane,
    Region(Option<Point>),
}

pub(super) struct Picker {
    tab: bool,
    client: ClientId,
    reply: Arc<UnixStream>,
    renderer: RatatuiSmithay,
    rect: Rect,
    selected: usize,
    step: Step,
    point: Point,
}

impl Drop for Picker {
    fn drop(&mut self) {
        // Wake the hangup watch even on cancellation or detach.
        let _ = self.reply.shutdown(Shutdown::Both);
    }
}

impl Picker {
    fn draw(&mut self, size: Point) -> anyhow::Result<()> {
        let (cw, ch) = self.renderer.cell_pixel_size();
        let cols = (size.0 as usize / cw).min(42);
        let rows = (size.1 as usize / ch).min(10);
        anyhow::ensure!(cols >= 22 && rows >= 9, "display too small");
        let (w, h) = ((cols * cw) as i32, (rows * ch) as i32);
        self.rect = Rect::new(((size.0 - w) / 2, (size.1 - h) / 2).into(), (w, h).into());
        self.renderer.resize(w, h);
        let area = Cells::new(0, 0, cols as u16, rows as u16);
        let mut cells = Buffer::empty(area);
        let gold = Color::Rgb(255, 201, 60);
        let dim = Color::Rgb(147, 166, 194);
        Block::bordered()
            .border_style(Style::new().fg(dim))
            .render(area, &mut cells);
        let mut line = |y, text: &str, style: Style| {
            cells.set_stringn(2, y, text, cols - 4, style);
        };
        line(1, "✦ Share your screen", Style::new().fg(gold));
        for (i, label) in ITEMS.iter().enumerate() {
            if i == 1 && !self.tab {
                continue;
            }
            let (prefix, style) = if self.selected == i {
                ("› ", Style::new().fg(gold))
            } else {
                ("  ", Style::new().fg(Color::White))
            };
            line(
                FIRST as u16 + i as u16 - u16::from(!self.tab && i > 1),
                &format!("{prefix}{label}"),
                style,
            );
        }
        let hint = match self.selected {
            1 => "Pauses when you switch tabs",
            2 | 3 => "Includes anything covering the area",
            _ => "Enter to share   Esc to cancel",
        };
        line(rows as u16 - 2, hint, Style::new().fg(dim));
        self.renderer
            .draw(&cells, &(0..rows as u16).collect::<Vec<_>>(), None)
    }

    fn hit(&self) -> Option<usize> {
        if !self.rect.contains(self.point) {
            return None;
        }
        let y = (self.point.1 - self.rect.loc.y) / self.renderer.cell_pixel_size().1 as i32;
        let i = usize::try_from(y - FIRST).ok()?;
        let i = i + usize::from(!self.tab && i >= 1);
        (i < ITEMS.len()).then_some(i)
    }
}

impl Capture {
    pub(in crate::compositor::state) fn picker_cursor(&self) -> Option<CursorIcon> {
        Some(match self.picker.as_ref()?.step {
            Step::Menu => CursorIcon::Default,
            _ => CursorIcon::Crosshair,
        })
    }
}

impl State {
    pub(in crate::compositor::state) fn pick_cast_source(
        &mut self,
        handle: &LoopHandle<'static, Self>,
        pid: i32,
        reply: UnixStream,
    ) {
        if self.detached() || self.cast.picker.is_some() || self.cast.streams.len() >= 4 {
            return;
        }
        let Some(client) = self
            .cast
            .managers
            .iter()
            .find_map(|(p, m)| (*p == pid).then(|| m.client()).flatten())
        else {
            return;
        };
        let Some(renderer) = self
            .terminal_renderer
            .as_ref()
            .and_then(|r| r.overlay_renderer().ok())
        else {
            return;
        };
        // Abandon the modal immediately if the chooser exits or times out.
        let reply = Arc::new(reply);
        let watch = Generic::new(reply.clone(), Interest::READ, Mode::Level);
        if handle
            .insert_source(watch, |_, peer, state| {
                if state
                    .cast
                    .picker
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(&p.reply, peer))
                {
                    state.finish_picker(None);
                }
                Ok(PostAction::Remove)
            })
            .is_err()
        {
            return;
        }
        let scale = self
            .output
            .as_ref()
            .map_or(1., |o| o.current_scale().fractional_scale());
        let (x, y) = self.pointer_location.unwrap_or_default();
        let mut picker = Box::new(Picker {
            tab: !self.space.visible && self.tab_transition.is_none() && self.multiplexer.is_some(),
            client: client.id(),
            reply,
            renderer,
            rect: Rect::default(),
            selected: 0,
            step: Step::Menu,
            point: ((x * scale) as i32, (y * scale) as i32),
        });
        if picker.draw(self.output_size).is_err() {
            return;
        }
        self.cast.grant = None;
        for stream in &mut self.cast.streams {
            stream.preview = false;
        }
        self.shell_key_repeat = None;
        self.cast.picker = Some(picker);
        self.request_redraw();
    }

    pub(crate) fn cast_panel(&self) -> Option<(&MemoryRenderBuffer, Rect)> {
        let p = self.cast.picker.as_ref()?;
        matches!(p.step, Step::Menu).then(|| (p.renderer.pixels(), p.rect))
    }

    pub(crate) fn cast_outline(&self) -> Option<Rect> {
        let p = self.cast.picker.as_ref()?;
        match p.step {
            Step::Pane => {
                let Bounds::Visible(rect) = self.pick_pane(p.point)?.bounds(self) else {
                    return None;
                };
                Some(rect)
            }
            Step::Region(Some(a)) => Some(region(a, p.point)),
            _ => None,
        }
    }

    fn pick_pane(&self, point: Point) -> Option<Source> {
        let scale = self.output.as_ref()?.current_scale().fractional_scale();
        let loc = (point.0 as f64 / scale, point.1 as f64 / scale);
        let target = if self.space.visible && self.fullscreen.is_none() {
            let (x, y) = self.space_point(loc);
            self.space
                .at(x, y, &self.window_panes, &self.terminal_visible_panes)?
        } else {
            self.capture_target(self.pane_at_pointer(loc)?.id)
        };
        Some(Source::Pane(target))
    }

    fn finish_picker(&mut self, source: Option<Source>) {
        if let Some(picker) = self.cast.picker.take() {
            if let Some(source) = source
                && matches!(source.bounds(self), Bounds::Visible(_))
                && (&*picker.reply).write_all(&[1]).is_ok()
            {
                self.cast.grant = Some(Grant {
                    client: picker.client.clone(),
                    expires: Instant::now() + std::time::Duration::from_secs(10),
                    source,
                    preview: self.cast.streams.is_empty(),
                });
            }
            self.request_redraw();
        }
    }

    fn pick_item(&mut self, i: usize) {
        let Some(p) = self.cast.picker.as_mut() else {
            return;
        };
        match i {
            0 => self.finish_picker(Some(Source::Screen)),
            1 => self.finish_picker(
                self.multiplexer
                    .as_ref()
                    .map(|m| Source::Tab(m.active_tab_id())),
            ),
            2 => p.step = Step::Pane,
            _ => p.step = Step::Region(None),
        }
        self.request_redraw();
    }

    pub(in crate::compositor::state) fn cast_key(&mut self, code: u32, pressed: bool) -> bool {
        if !pressed && self.cast.release == Some(code) {
            self.cast.release = None;
            return true;
        }
        let Some(p) = self.cast.picker.as_mut() else {
            return false;
        };
        // Let releases of modifiers already held before the dialog reach XKB.
        if !pressed {
            return false;
        }
        self.cast.release = Some(code);
        if code == 9 {
            self.finish_picker(None);
            return true;
        }
        if matches!(p.step, Step::Menu) {
            match code {
                36 | 104 => {
                    let selected = p.selected;
                    self.pick_item(selected);
                }
                111 | 116 | 44 | 45 => {
                    let step = if matches!(code, 111 | 45) {
                        ITEMS.len() - 1
                    } else {
                        1
                    };
                    p.selected = (p.selected + step) % ITEMS.len();
                    if p.selected == 1 && !p.tab {
                        p.selected = (p.selected + step) % ITEMS.len();
                    }
                    let _ = p.draw(self.output_size);
                    self.request_redraw();
                }
                _ => {}
            }
        }
        true
    }

    pub(in crate::compositor::state) fn cast_pointer(&mut self, pointer: &Pointer) -> bool {
        if let Pointer::Button(b) = pointer
            && !b.data.pressed
            && b.data.code == 0x110
            && std::mem::take(&mut self.cast.release_button)
        {
            return true;
        }
        let Some(p) = self.cast.picker.as_mut() else {
            return false;
        };
        match pointer {
            Pointer::Motion(m) => {
                let (w, h) = self.output_size;
                p.point = (
                    (m.data[0].clamp(0., 1.) * w as f64) as i32,
                    (m.data[1].clamp(0., 1.) * h as f64) as i32,
                );
                let scale = self
                    .output
                    .as_ref()
                    .map_or(1., |o| o.current_scale().fractional_scale());
                self.pointer_location = Some((p.point.0 as f64 / scale, p.point.1 as f64 / scale));
                if matches!(p.step, Step::Menu) {
                    if let Some(i) = p.hit()
                        && p.selected != i
                    {
                        p.selected = i;
                        let _ = p.draw(self.output_size);
                        self.request_redraw();
                    }
                } else {
                    self.request_redraw();
                }
            }
            Pointer::Button(b) if b.data.code == 0x110 => {
                let point = p.point;
                match (&p.step, b.data.pressed) {
                    (Step::Menu, true) => {
                        self.cast.release_button = true;
                        if let Some(i) = p.hit() {
                            self.pick_item(i);
                        } else {
                            self.finish_picker(None);
                        }
                    }
                    (Step::Pane, true) => {
                        self.cast.release_button = true;
                        if let Some(source) = self.pick_pane(point) {
                            self.finish_picker(Some(source));
                        }
                    }
                    (Step::Region(_), true) => p.step = Step::Region(Some(point)),
                    (Step::Region(Some(a)), false) => {
                        let rect = region(*a, point);
                        self.finish_picker(
                            (rect.size.w >= 2 && rect.size.h >= 2).then_some(Source::Region(rect)),
                        );
                    }
                    _ => {}
                }
            }
            Pointer::Button(b) if b.data.pressed => self.finish_picker(None),
            _ => {}
        }
        true
    }
}

fn region(a: Point, b: Point) -> Rect {
    Rect::new(
        (a.0.min(b.0), a.1.min(b.1)).into(),
        ((a.0 - b.0).abs(), (a.1 - b.1).abs()).into(),
    )
}
