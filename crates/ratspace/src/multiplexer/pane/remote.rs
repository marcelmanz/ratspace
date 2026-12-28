//! A local layout leaf with a remote owner. The owner fits the PTY or component
//! to the visible grid, while graphical apps keep their own surface size.
mod dialog;

use super::{Content, Pane, PaneId, Statuses};
use crate::session::profiles::{Profile, Profiles};
use crossterm::event::Event;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier},
};
use ratspace_client::{Image, Sender, Update, model};
use std::io;

pub(crate) struct RemotePane {
    pub key: String,
    pub machine: String,
    pub profile: Profile,
    pub generation: String,
    pub id: u64,
    pub sender: Option<Sender>,
    pub confirm: bool,
    pub graphical: bool,
    pub space: Option<model::Area>,
    pub component: Option<String>,
    pub pane_scoped: bool,
    pub viewport: std::cell::Cell<Option<(u16, u16)>>,
    pub approval: Option<(u64, String)>,
    pub(super) size: (u16, u16),
    pub(super) statuses: Statuses,
    pub(super) image: Option<Image>,
    grid: Option<Buffer>,
    overlay: Option<Buffer>,
    origin: (u16, u16),
    cropped: Option<Buffer>,
    reports: String,
    pub image_bounds: std::cell::Cell<Option<Rect>>,
}

impl Pane {
    // A mirror is kept until its owner closes it. Its data scope can still
    // be pane-local, independent of that lifetime.
    pub(crate) fn data_scope(&self) -> Option<ratspace_component::workspace::Scope> {
        use ratspace_component::workspace::Scope;
        match self.remote() {
            None => self.scope(),
            Some(r) => r.component.as_ref().map(|_| {
                if r.pane_scoped {
                    Scope::Pane
                } else {
                    Scope::Workspace
                }
            }),
        }
    }

    pub(crate) fn remote(&self) -> Option<&RemotePane> {
        if let Content::Remote(r) = &self.content {
            Some(r)
        } else {
            None
        }
    }

    pub(crate) fn remote_mut(&mut self) -> Option<&mut RemotePane> {
        if let Content::Remote(r) = &mut self.content {
            Some(r)
        } else {
            None
        }
    }

    pub(crate) fn imported(
        key: &str,
        machine: &str,
        generation: &str,
        meta: &model::Pane,
        sender: Sender,
        profiles: &Profiles,
    ) -> Self {
        let mut p = Self::window(PaneId::first(), false);
        p.sources.clear();
        p.content = Content::Remote(Box::new(RemotePane {
            key: key.into(),
            machine: machine.into(),
            profile: profiles
                .get(key.split_once(':').unwrap().0)
                .cloned()
                .unwrap_or_default(),
            generation: generation.into(),
            id: meta.id,
            sender: Some(sender),
            confirm: false,
            component: meta.component.clone(),
            pane_scoped: meta.pane_scoped,
            viewport: Default::default(),
            approval: None,
            graphical: meta.graphical,
            space: meta.space,
            size: (1, 1),
            statuses: Statuses::default(),
            image: None,
            grid: None,
            overlay: None,
            origin: (0, 0),
            cropped: None,
            reports: String::new(),
            image_bounds: Default::default(),
        }));
        p.remote_meta(meta);
        p
    }

    pub(crate) fn remote_meta(&mut self, meta: &model::Pane) {
        let Some(r) = self.remote_mut() else { return };
        if r.component != meta.component || r.graphical != meta.graphical {
            r.component.clone_from(&meta.component);
            r.viewport.set(None);
            r.cropped = None;
            r.overlay = None;
        }
        r.pane_scoped = meta.pane_scoped;
        r.graphical = meta.graphical;
        r.space = meta.space;
        let changed = r.approval != meta.approval || r.reports != meta.statuses;
        if changed {
            r.approval.clone_from(&meta.approval);
            r.reports.clone_from(&meta.statuses);
            r.statuses = Statuses::default();
            if let Ok(reports) =
                serde_json::from_str::<Vec<crate::terminal::status::Report>>(&meta.statuses)
            {
                for report in reports {
                    if report.validate().is_ok() {
                        r.statuses.report(report);
                    }
                }
            }
            if let Some((_, question)) = &r.approval {
                r.statuses.set_approval(Some(question));
            }
        }
        let title = meta.title.replace(char::is_control, "");
        let (_, session) = r.key.split_once(':').unwrap();
        self.title = format!("{}:{session} · {title}", r.display_name());
    }

    pub(crate) fn update_remote_profile(&mut self, profiles: &Profiles) {
        let Content::Remote(r) = &mut self.content else {
            return;
        };
        let profile = profiles.get(r.host()).cloned().unwrap_or_default();
        if r.profile == profile {
            return;
        }
        if let Some(rest) = self.title.strip_prefix(r.display_name()) {
            self.title = format!("{}{rest}", profile.label(r.host()));
        }
        r.profile = profile;
        if r.dimmed() {
            r.fit();
        }
    }
}

impl RemotePane {
    fn host(&self) -> &str {
        self.key.split_once(':').unwrap().0
    }

    pub(crate) fn display_name(&self) -> &str {
        self.profile.label(self.host())
    }

    pub fn dimmed(&self) -> bool {
        self.sender.is_none() || self.confirm
    }

    pub fn update(&mut self, mut update: Update) -> io::Result<()> {
        if let Some(image) = update.image.take() {
            self.image = image
        }
        update.apply(&mut self.grid)?;
        self.fit();
        Ok(())
    }

    pub fn resize(&mut self, w: u16, h: u16) {
        if self.size == (w, h) {
            return;
        }
        self.size = (w, h);
        if self.viewport.get().is_some() {
            self.sync_viewport();
        }
        self.fit();
    }

    // Only send after the host has subscribed this pane. Failed sends stay
    // pending for the next subscription check instead of blocking the UI.
    pub(crate) fn sync_viewport(&self) {
        let (w, h) = self.size;
        if !self.graphical
            && self.viewport.get() != Some(self.size)
            && let Some(sender) = &self.sender
            && sender.input(self.id, &Event::Resize(w, h)).is_ok()
        {
            self.viewport.set(Some(self.size));
        }
    }

    pub fn source_grid(&self) -> Option<&Buffer> {
        self.grid
            .as_ref()
            .filter(|_| !self.dimmed() && !self.graphical)
    }

    pub fn grid(&self) -> Option<&Buffer> {
        self.overlay
            .as_ref()
            .or(self.cropped.as_ref())
            .or(self.grid.as_ref())
    }

    pub fn send(&self, mut event: Event) -> bool {
        if self.dimmed() {
            return false;
        }
        if let Event::Mouse(mouse) = &mut event {
            if self.graphical {
                let Some(bounds) = self.image_bounds.get() else {
                    return false;
                };
                let x = (mouse.column as f64 + 0.5 - f64::from(bounds.x)) / f64::from(bounds.width);
                let y = (mouse.row as f64 + 0.5 - f64::from(bounds.y)) / f64::from(bounds.height);
                if !(0.0..1.0).contains(&x) || !(0.0..1.0).contains(&y) {
                    return false;
                }
                mouse.column = (x * 65535.) as u16;
                mouse.row = (y * 65535.) as u16;
            } else {
                mouse.column = mouse.column.saturating_add(self.origin.0);
                mouse.row = mouse.row.saturating_add(self.origin.1);
            }
        }
        self.sender
            .as_ref()
            .is_some_and(|s| s.input(self.id, &event).is_ok())
    }

    pub fn fit(&mut self) {
        let (w, h) = self.size;
        self.origin = (0, 0);
        let area = Rect::new(0, 0, w, h);
        if self.graphical
            && let Some(im) = &mut self.image
        {
            im.area = area
        }
        self.cropped = None;
        if let Some(b) = &self.grid
            && !b.area.is_empty()
            && !self.graphical
            && (b.area.width > w || b.area.height > h)
        {
            let i = b
                .content
                .iter()
                .rposition(|c| c.modifier.contains(Modifier::REVERSED))
                .or_else(|| {
                    if self.component.is_none() {
                        b.content.iter().rposition(|c| c.symbol() != " ")
                    } else {
                        None
                    }
                })
                .unwrap_or_default();
            let x = (i % usize::from(b.area.width)) as u16;
            let y = (i / usize::from(b.area.width)) as u16;
            let (left, top) = (
                x.saturating_add(1).saturating_sub(w),
                y.saturating_add(1).saturating_sub(h),
            );
            self.origin = (left, top);
            let mut shown = Buffer::empty(area);
            for row in 0..h.min(b.area.height - top) {
                for col in 0..w.min(b.area.width - left) {
                    shown[(col, row)].clone_from(&b[(col + left, row + top)]);
                }
            }
            self.cropped = Some(shown);
        }
        self.overlay = None;
        if self.dimmed() {
            let mut buffer = Buffer::empty(area);
            if let Some(b) = self.grid() {
                for row in 0..h.min(b.area.height) {
                    for col in 0..w.min(b.area.width) {
                        buffer[(col, row)].clone_from(&b[(col, row)]);
                        buffer[(col, row)].modifier.insert(Modifier::DIM);
                    }
                }
            }
            if self.graphical
                && let (Some(img), Some(r)) = (&self.image, self.image_bounds.get())
            {
                // Keep a dim version of the last picture behind the confirmation.
                // This runs only on disconnect, resize or a change to the prompt.
                for y in 0..r.height.min(h.saturating_sub(r.y)) {
                    for x in 0..r.width.min(w.saturating_sub(r.x)) {
                        let col = usize::from(x) * usize::from(img.width) / usize::from(r.width);
                        let sample = |half: usize| {
                            let row = (usize::from(y) * 2 + half) * usize::from(img.height)
                                / (usize::from(r.height) * 2);
                            let i = (row * usize::from(img.width) + col) * 4;
                            Color::Rgb(
                                img.pixels[i] / 3,
                                img.pixels[i + 1] / 3,
                                img.pixels[i + 2] / 3,
                            )
                        };
                        buffer[(r.x + x, r.y + y)]
                            .set_char('▀')
                            .set_fg(sample(0))
                            .set_bg(sample(1));
                    }
                }
            }
            let accent = self.profile.color.fg();
            if self.confirm {
                let host = self.sender.as_ref().map(|_| self.machine.as_str());
                dialog::confirm(&mut buffer, host, accent);
            } else {
                dialog::offline(&mut buffer, self.display_name(), accent);
            }
            self.overlay = Some(buffer);
        }
    }
}
