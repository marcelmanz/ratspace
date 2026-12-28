//! Capture once on connection. Later captures require opt-in.
use super::{
    automation::{CHANGED, EXIT},
    images::{self, Region},
};
use std::time::{Duration, Instant};
const CAPTURE: Port<()> = Port::signal("capture");
use super::{
    SCREENSHOT,
    monitor::{BLUE, GREEN, MUTED, PANEL, Snapshot, TEXT},
};
use ratspace_component::prelude::*;
use serde_json::json;

enum Trigger {
    Manual,
    Region,
    Signal,
}

#[derive(Default)]
struct Capture {
    windows: Vec<(String, String)>,
    index: usize,
    initial: bool,
    destination: Option<super::output::Destination>,
    path: Option<String>,
    revision: Option<u64>,
    image: Option<images::Image>,
    status: String,
    auto_capture: bool,
    automatic: images::Recent,
    last: Option<Instant>,
    crop: Option<(image::DynamicImage, Region)>,
}

pub(super) fn run() -> anyhow::Result<()> {
    let mut capture = Capture::default();
    capture.refresh();
    ratspace_component::run(capture)?;
    Ok(())
}

impl Capture {
    fn refresh(&mut self) -> bool {
        let Ok(value) = Scope::current().snapshot() else {
            let changed = !self.windows.is_empty();
            self.windows.clear();
            self.index = 0;
            self.reset();
            return changed;
        };
        let route = if Scope::current() == Scope::Workspace {
            let id = std::env::var("RATSPACE_PANE").unwrap_or_default();
            value["panes"]
                .as_array()
                .and_then(|panes| panes.iter().find(|p| p["id"] == id))
                .and_then(|p| p.get("destination"))
        } else {
            value.get("destination")
        };
        let destination = route.and_then(|d| serde_json::from_value(d.clone()).ok());
        let rerouted = self.destination != destination;
        self.destination = destination;
        let current = self.windows.get(self.index).map(|w| &w.0);
        self.revision = current.and_then(|id| {
            ["panes", "apps"]
                .into_iter()
                .flat_map(|group| value[group].as_array().into_iter().flatten())
                .find(|v| v["id"] == *id)?
                .get("revision")?
                .as_u64()
        });
        let terminals = value["panes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["component"].is_null() && p["dialog"] != true && p["pid"].is_number())
            .filter_map(|p| {
                p["id"].as_str().map(|id| {
                    (
                        id.to_owned(),
                        p["title"].as_str().unwrap_or("Terminal").to_owned(),
                    )
                })
            })
            .collect::<Vec<_>>();
        let Ok(snapshot) = serde_json::from_value::<Snapshot>(value) else {
            return false;
        };
        let windows: Vec<_> = snapshot
            .apps
            .into_iter()
            .filter(|a| a.pane.is_some())
            .map(|a| {
                let label = a
                    .title
                    .as_deref()
                    .filter(|t| !t.is_empty())
                    .or(a.app_id.as_deref())
                    .unwrap_or("Window")
                    .replace(char::is_control, "");
                (a.id, label)
            })
            .chain(terminals)
            .collect();
        if windows == self.windows {
            return rerouted;
        }
        let current = self.windows.get(self.index).map(|w| &w.0);
        self.index = windows
            .iter()
            .position(|a| Some(&a.0) == current)
            .unwrap_or_default();
        if windows.get(self.index).map(|w| &w.0) != current {
            self.reset();
            self.initial = Scope::current() == Scope::Pane && !windows.is_empty();
        }
        self.windows = windows;
        true
    }

    fn first_frame(&mut self) -> bool {
        if !std::mem::take(&mut self.initial) {
            return false;
        }
        if let Err(e) = self.grab(Trigger::Signal) {
            self.status = e.to_string();
        }
        true
    }

    fn reset(&mut self) {
        self.initial = false;
        self.revision = None;
        self.auto_capture = false;
        self.crop = None;
        self.path = None;
        self.image = None;
        self.status.clear();
    }

    fn forward(&mut self, manual: bool) {
        if let (Some(dest), Some(path)) = (&self.destination, &self.path) {
            // An auto-capture must not feed its own changes back into the source.
            if !manual
                && self
                    .windows
                    .get(self.index)
                    .is_some_and(|(id, _)| id == &dest.pane || Some(id) == dest.app.as_ref())
            {
                return;
            }
            self.status = dest
                .paste(path, true, manual)
                .unwrap_or_else(|e| e.to_string());
        }
    }

    fn publish(
        &mut self,
        path: String,
        image: image::DynamicImage,
        manual: bool,
    ) -> anyhow::Result<()> {
        SCREENSHOT.send(&path)?;
        self.status = format!("{} × {}  {}", image.width(), image.height(), path);
        self.image = Some(images::prepare(&image, None));
        self.path = Some(path);
        self.forward(manual);
        Ok(())
    }

    fn grab(&mut self, trigger: Trigger) -> anyhow::Result<()> {
        let Some((id, _)) = self.windows.get(self.index) else {
            return Ok(());
        };
        // The user may have disconnected a pane since the last tick.
        let id = id.clone();
        if self.refresh() && self.windows.get(self.index).is_none_or(|w| w.0 != id) {
            anyhow::bail!("Window changed. Select a window again");
        }
        if let Some((image, r)) = self.crop.take() {
            let (x, y, w, h) = r.bounds(image.width(), image.height());
            let cut = image.crop_imm(x, y, w, h);
            return self.publish(images::save(cut.to_rgba8())?, cut, true);
        }
        let result = workspace::call(
            if id.starts_with("pane-") {
                "pane.screenshot"
            } else {
                "app.capture"
            },
            &json!({"id":id}),
        )?;
        let path = serde_json::from_value::<String>(result["path"].clone())?;
        if matches!(trigger, Trigger::Signal) {
            self.automatic.remember(&path);
        }
        let image = images::png(path.as_ref());
        if matches!(trigger, Trigger::Region) {
            std::fs::remove_file(&path)?;
            let image = image?;
            self.auto_capture = false;
            self.image = Some(images::prepare(&image, Some(Region::default())));
            self.crop = Some((image, Region::default()));
            self.status = "Choose the area to share".into();
            Ok(())
        } else {
            self.publish(path, image?, matches!(trigger, Trigger::Manual))
        }
    }
}

impl Component for Capture {
    fn ports(&self) -> Ports {
        Ports::new()
            .input(CHANGED)
            .input(CAPTURE)
            .input(EXIT)
            .output(SCREENSHOT)
    }

    fn message(&mut self, msg: &PortMessage) -> bool {
        if !self.auto_capture
            || !(CAPTURE.read(msg).ok().flatten().is_some()
                || CHANGED.read(msg).ok().flatten().is_some()
                || EXIT.read(msg).ok().flatten().is_some())
            || self
                .last
                .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return false;
        }
        self.last = Some(Instant::now());
        if let Err(e) = self.grab(Trigger::Signal) {
            self.auto_capture = false;
            self.status = e.to_string()
        }
        true
    }

    fn disconnected(&mut self, _: &str) -> bool {
        self.auto_capture = false;
        self.refresh();
        true
    }

    fn tick(&mut self) -> bool {
        let previous = self.destination.clone();
        let before = self.revision;
        let changed = self.refresh();
        if self.first_frame() {
            return true;
        }
        if previous != self.destination && self.crop.is_none() {
            if self.destination.is_some() {
                self.forward(true);
            } else {
                self.status = self.path.clone().unwrap_or_default();
            }
            return true;
        }
        if self.auto_capture && before.is_some() && self.revision != before {
            if self
                .last
                .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
            {
                self.revision = before;
                return changed;
            }
            self.last = Some(Instant::now());
            if let Err(e) = self.grab(Trigger::Signal) {
                self.auto_capture = false;
                self.status = e.to_string();
            }
            return true;
        }
        changed
    }

    fn event(&mut self, event: Event) -> bool {
        if matches!(event, Event::Resize(..) | Event::FocusGained) {
            return self.first_frame();
        }
        let Event::Key(key) = event else { return false };
        if key.kind == crossterm::event::KeyEventKind::Release {
            return false;
        }
        if key.code == KeyCode::Esc {
            self.reset();
            return true;
        }
        if let Some((image, r)) = &mut self.crop
            && key.code != KeyCode::Enter
        {
            if !r.adjust(key.code, key.modifiers.contains(KeyModifiers::SHIFT)) {
                return false;
            }
            self.image = Some(images::prepare(image, Some(*r)));
            return true;
        }
        let n = self.windows.len().max(1);
        let before = self.index;
        match key.code {
            KeyCode::BackTab => self.index = (self.index + n - 1) % n,
            KeyCode::Tab => self.index = (self.index + 1) % n,
            KeyCode::Char('a')
                if !self.windows.is_empty()
                    && key.kind == crossterm::event::KeyEventKind::Press =>
            {
                self.auto_capture = !self.auto_capture
            }
            KeyCode::Enter | KeyCode::Char(' ' | 'r')
                if key.kind == crossterm::event::KeyEventKind::Press =>
            {
                if let Err(e) = self.grab(if key.code == KeyCode::Char('r') {
                    Trigger::Region
                } else {
                    Trigger::Manual
                }) {
                    self.status = e.to_string()
                }
            }
            _ => return false,
        }
        if self.index != before {
            self.reset();
            self.refresh();
        }
        true
    }

    fn render(&mut self, buf: &mut Buffer) {
        let area = buf.area;
        buf.set_style(area, Style::default().bg(PANEL).fg(TEXT));
        let [title, body, status, hint] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let label = self
            .windows
            .get(self.index)
            .map_or("Connect a terminal or app", |w| &w.1);
        Line::from(format!(
            " {}{label}",
            if self.auto_capture {
                "Auto-capture · "
            } else {
                ""
            }
        ))
        .bold()
        .fg(BLUE)
        .render(title, buf);
        Line::from(format!(" {}", self.status))
            .fg(GREEN)
            .render(status, buf);
        Line::from(if self.crop.is_some() {
            " arrows move   shift+arrows size   ↵ share   esc cancel"
        } else {
            " ↵ snap  r crop  a auto-capture  Tab target"
        })
        .fg(MUTED)
        .render(hint, buf);
        if body.is_empty() {
            return;
        }
        let Some(image) = &self.image else {
            Paragraph::new("Capture a PNG")
                .wrap(widgets::Wrap { trim: true })
                .fg(MUTED)
                .centered()
                .render(body, buf);
            return;
        };
        images::draw(image, body);
    }
}
