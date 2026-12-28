use crate::{Sender, View};
use anyhow::Result;
use crossterm::event::{
    Event, KeyCode as K, KeyEventKind, KeyModifiers, MouseButton as B, MouseEvent,
    MouseEventKind as M,
};
use ratatui::layout::Position;
use ratspace_protocol::Kind;

pub(super) enum Drag {
    Move(u64),
    Resize(u64),
    Pan,
}

impl View {
    pub(super) fn select(&mut self, id: u64) {
        if let Some(t) = self
            .meta
            .as_ref()
            .and_then(|m| m.tabs.iter().position(|t| t.panes.contains(&id)))
        {
            self.tab = t;
            self.active = id;
        }
    }

    fn switch(&mut self, index: usize) {
        if let Some(t) = self.meta.as_ref().and_then(|m| m.tabs.get(index)) {
            self.tab = index;
            self.active = t.panes.first().copied().unwrap_or(0);
            if self.space {
                self.camera.zoom = 0.
            }
        }
    }

    pub(super) fn input(&mut self, tx: &Sender, e: Event) -> Result<bool> {
        if self.help_input(&e) {
            return Ok(true);
        }
        if let Some(id) = self.confirm {
            if let Event::Key(k) = e
                && k.kind == KeyEventKind::Press
            {
                if k.code == K::Char('c') {
                    tx.close(id)?
                }
                self.confirm = None;
            }
            return Ok(true);
        }
        if let Event::Key(k) = &e
            && k.kind != KeyEventKind::Release
        {
            let leader = k
                .modifiers
                .contains(self.leader.unwrap_or(KeyModifiers::ALT));
            if self.meta.as_ref().is_some_and(|m| m.panes.is_empty()) {
                if leader && k.code == K::Char('d') {
                    return Ok(false);
                }
                if k.kind == KeyEventKind::Press
                    && ((k.modifiers.is_empty() && k.code == K::Enter)
                        || (leader && matches!(k.code, K::Enter | K::Char('n' | 't'))))
                {
                    // There is no pane to split. Older hosts also accept tab on ID zero.
                    tx.send(Kind::Action, 0, "tab")?;
                    self.follow_new = true;
                }
                return Ok(true);
            }
            if leader && let K::Char(mode @ ('m' | 'r')) = k.code {
                self.mode = (self.mode != Some(mode)).then_some(mode);
                return Ok(true);
            }
            if let Some(mode) = self.mode {
                let (dx, dy, dir) = match k.code {
                    K::Left | K::Char('h') => (-2., 0., "left"),
                    K::Right | K::Char('l') => (2., 0., "right"),
                    K::Up | K::Char('k') => (0., -1., "up"),
                    K::Down | K::Char('j') => (0., 1., "down"),
                    K::Esc | K::Enter => {
                        self.mode = None;
                        return Ok(true);
                    }
                    _ => return Ok(true),
                };
                if self.space {
                    if let Some(p) = self.camera.positions.get_mut(&self.active) {
                        if mode == 'm' {
                            p[0] += dx;
                            p[1] += dy;
                        } else {
                            p[2] = (p[2] + dx).clamp(10., 4096.);
                            p[3] = (p[3] + dy).clamp(4., 2048.);
                        }
                    }
                } else {
                    tx.send(Kind::Action, self.active, &format!("{mode}-{dir}"))?;
                }
                return Ok(true);
            }
        }
        match e {
            Event::Key(k) if k.kind == KeyEventKind::Release => {}
            Event::Key(k)
                if k.modifiers
                    .contains(self.leader.unwrap_or(KeyModifiers::ALT)) =>
            {
                let Some(meta) = &self.meta else {
                    return Ok(k.code != K::Char('d'));
                };
                let n = meta.tabs.len().max(1);
                self.follow_new = matches!(k.code, K::Char('n' | 'c' | 't') | K::Enter);
                match k.code {
                    K::Char('d') => return Ok(false),
                    K::Char(' ') => {
                        self.space = !self.space;
                        self.drag = None;
                    }
                    K::Char('q') if self.active != 0 => self.confirm = Some(self.active),
                    K::Char('[') => self.switch((self.tab + n - 1) % n),
                    K::Char(']') => self.switch((self.tab + 1) % n),
                    K::Char(c @ '1'..='9') => {
                        if let Some(i) = meta.tabs.iter().position(|t| t.number == c.to_string()) {
                            self.switch(i)
                        }
                    }
                    K::Char(c @ ('h' | 'l')) => {
                        let ids = if self.space {
                            meta.panes.iter().map(|p| p.id).collect()
                        } else {
                            meta.tabs
                                .get(self.tab)
                                .map(|t| t.panes.clone())
                                .unwrap_or_default()
                        };
                        if let Some(i) = ids.iter().position(|id| *id == self.active) {
                            let offset = if c == 'h' { ids.len() - 1 } else { 1 };
                            self.select(ids[(i + offset) % ids.len()]);
                            if self.space
                                && let Some(&[x, y, w, h]) = self.camera.positions.get(&self.active)
                            {
                                self.camera.x =
                                    self.bounds.width as f64 / 2. - (x + w / 2.) * self.camera.zoom;
                                self.camera.y = self.bounds.height as f64 / 2.
                                    - (y + h / 2.) * self.camera.zoom;
                            }
                        }
                    }
                    K::Char('n') | K::Enter => tx.send(Kind::Action, self.active, "split")?,
                    K::Char('t') => tx.send(Kind::Action, self.active, "tab")?,
                    K::Char('c') => tx.send(Kind::Action, self.active, "picker")?,
                    K::Char('\\') => tx.send(Kind::Action, self.active, "layout")?,
                    K::Char('0') if self.space => self.camera.zoom = 0.,
                    K::Char(c @ ('=' | '+' | '-')) if self.space => self.camera.zoom_at(
                        self.bounds.width as f64 / 2.,
                        self.bounds.height as f64 / 2.,
                        if c == '-' { 0.8 } else { 1.25 },
                    ),
                    K::Left if self.space => self.camera.x += 6.,
                    K::Right if self.space => self.camera.x -= 6.,
                    K::Up if self.space => self.camera.y += 3.,
                    K::Down if self.space => self.camera.y -= 3.,
                    _ => {}
                }
            }
            Event::Mouse(mouse) => self.mouse(tx, mouse)?,
            Event::Key(_) | Event::Paste(_) if self.active != 0 => tx.input(self.active, &e)?,
            _ => {}
        }
        Ok(true)
    }

    fn mouse(&mut self, tx: &Sender, mut m: MouseEvent) -> Result<()> {
        let (x, y) = (m.column, m.row);
        let hit = self
            .regions
            .iter()
            .rev()
            .find(|r| r.area.contains(Position::new(x, y)))
            .copied();
        if !self.space
            && let Some(Drag::Resize(id)) = self.drag
        {
            if matches!(m.kind, M::Up(_)) {
                self.drag = None;
                return Ok(());
            }
            if matches!(m.kind, M::Drag(_)) {
                let (dx, dy) = (f64::from(x) - self.last.0, f64::from(y) - self.last.1);
                let dir = if dx.abs() > dy.abs() {
                    if dx > 0. { "right" } else { "left" }
                } else if dy > 0. {
                    "down"
                } else {
                    "up"
                };
                self.last = (x.into(), y.into());
                tx.send(Kind::Action, id, &format!("r-{dir}"))?;
                return Ok(());
            }
        }
        let pan = m.modifiers.contains(KeyModifiers::CONTROL) || hit.is_none();
        let cam = &mut self.camera;
        let delta = (f64::from(x) - self.last.0, f64::from(y) - self.last.1);
        self.last = (x.into(), y.into());
        if self.space {
            match m.kind {
                M::ScrollUp | M::ScrollDown if pan => {
                    cam.zoom_at(
                        x.into(),
                        y.into(),
                        if m.kind == M::ScrollUp {
                            1.15
                        } else {
                            1. / 1.15
                        },
                    );
                    return Ok(());
                }
                M::Down(B::Middle) => {
                    self.drag = Some(Drag::Pan);
                    return Ok(());
                }
                M::Down(B::Left) if hit.is_none() => {
                    self.drag = Some(Drag::Pan);
                    return Ok(());
                }
                M::Up(_) if self.drag.take().is_some() => return Ok(()),
                M::Drag(_) if self.drag.is_some() => {
                    match self.drag.as_ref().unwrap() {
                        Drag::Pan => {
                            cam.x += delta.0;
                            cam.y += delta.1;
                        }
                        Drag::Move(id) | Drag::Resize(id) => {
                            if let Some(pos) = cam.positions.get_mut(id) {
                                if matches!(self.drag, Some(Drag::Resize(_))) {
                                    pos[2] = (pos[2] + delta.0 / cam.zoom).max(10.);
                                    pos[3] = (pos[3] + delta.1 / cam.zoom).max(4.);
                                } else {
                                    pos[0] += delta.0 / cam.zoom;
                                    pos[1] += delta.1 / cam.zoom;
                                }
                            }
                        }
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
        let Some(r) = hit else { return Ok(()) };
        if let M::Down(B::Left) = m.kind {
            self.select(r.id);
            if !self.space && (x + 1 == r.area.right() || y + 1 == r.area.bottom() || x == r.area.x)
            {
                self.drag = Some(Drag::Resize(r.id));
                return Ok(());
            }
            if self.space && y == r.area.y {
                self.drag = Some(Drag::Move(r.id));
                return Ok(());
            }
            if self.space && x + 1 == r.area.right() && y + 1 == r.area.bottom() {
                self.drag = Some(Drag::Resize(r.id));
                return Ok(());
            }
        }
        if matches!(m.kind, M::Moved) {
            return Ok(());
        }
        let Some(frame) = self.frames.get(&r.id) else {
            return Ok(());
        };
        let Some(grid) = frame.grid.as_ref() else {
            return Ok(());
        };
        let (sx, sy) = crate::render::crop(grid, r.area);
        m.column = (x - r.area.x).saturating_sub(1) + sx;
        m.row = (y - r.area.y).saturating_sub(1) + sy;
        if frame.image.is_some()
            && self
                .meta
                .as_ref()
                .is_some_and(|meta| meta.panes.iter().any(|p| p.id == r.id && p.graphical))
        {
            m.column = ((x - r.area.x).saturating_sub(1) as u32 * 65535
                / u32::from(r.area.width - 2))
            .min(65535) as u16;
            m.row = ((y - r.area.y).saturating_sub(1) as u32 * 65535 / u32::from(r.area.height - 2))
                .min(65535) as u16;
        }
        tx.input(r.id, &Event::Mouse(m))
    }
}
