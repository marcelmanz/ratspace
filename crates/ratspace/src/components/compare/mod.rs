//! Two connected values compare live. Pin one value to compare successive edits.
mod sample;
use super::{
    DIFF, FILE, SCREENSHOT, TEXT_INPUT,
    automation::LATEST,
    explorer::diff::Diff,
    images,
    monitor::{BLUE, GREEN, MUTED, PANEL, TEXT},
};
use ratspace_component::prelude::*;
use sample::{Content, Sample};

pub(super) fn run() -> anyhow::Result<()> {
    let view = Review {
        git: Diff::new(&std::env::current_dir()?),
        titles: Default::default(),
        git_only: false,
        inputs: vec![],
        base: None,
        view: None,
        published: String::new(),
        recent: images::Recent::default(),
        scroll: 0,
    };
    ratspace_component::run(view)?;
    Ok(())
}

struct Review {
    git: Diff,
    titles: std::collections::BTreeMap<String, String>,
    git_only: bool,
    inputs: Vec<(String, Sample)>,
    base: Option<(String, Content)>,
    view: Option<View>,
    published: String,
    recent: images::Recent,
    scroll: usize,
}

struct View {
    title: String,
    patch: String,
    lines: Vec<Line<'static>>,
    image: Option<images::Image>,
}

impl View {
    fn note(text: String) -> Self {
        Self {
            title: text,
            patch: String::new(),
            lines: vec![],
            image: None,
        }
    }
}

impl Review {
    fn update(&mut self, force: bool) -> bool {
        let Ok(inputs) = workspace::inputs() else {
            return false;
        };
        if self
            .base
            .as_ref()
            .is_some_and(|(id, _)| !inputs.iter().any(|i| &i.id == id))
        {
            self.base = None;
        }
        let titles = inputs
            .iter()
            .map(|i| (i.id.clone(), i.title.clone()))
            .collect();
        let samples: Vec<_> = inputs
            .iter()
            .filter_map(|input| Some((input.id.clone(), Sample::from(input)?)))
            .collect();
        if samples == self.inputs && titles == self.titles && !force {
            return false;
        }
        self.titles = titles;
        self.inputs = samples;
        self.scroll = 0;
        let active = !self.git_only && (self.base.is_some() || self.inputs.len() >= 2);
        if active {
            if self.view.is_none() {
                let _ = FILE.send(&String::new());
                self.git.clear_selection();
            }
            self.view = Some(match self.compare() {
                Ok(view) => view,
                Err(e) => {
                    let _ = SCREENSHOT.send(&String::new());
                    View::note(e.to_string())
                }
            });
        } else if self.view.take().is_some() {
            let _ = SCREENSHOT.send(&String::new());
            self.git.tick();
        }
        true
    }

    fn compare(&mut self) -> anyhow::Result<View> {
        let (right_id, last) = self
            .inputs
            .last()
            .ok_or_else(|| anyhow::anyhow!("Waiting for input"))?;
        let temp;
        let (left_id, first) = if let Some((id, content)) = &self.base {
            (id, content)
        } else {
            let (id, source) = &self.inputs[0];
            temp = source.load()?;
            (id, &temp)
        };
        let result = sample::compare(first, &last.load()?)?;
        let name = |id: &String| self.titles.get(id).map(String::as_str).unwrap_or("Input");
        let mut title = format!("{} → {}", name(left_id), name(right_id));
        let mut path = String::new();
        let image = if let Some(image) = result.image {
            title.push_str(&format!(" · {}", result.patch));
            let image = image::DynamicImage::ImageRgba8(image);
            let small = images::prepare(&image, None);
            path = images::save(image.into_rgba8())?;
            self.recent.remember(&path);
            Some(small)
        } else {
            None
        };
        SCREENSHOT.send(&path)?;
        Ok(View {
            title,
            lines: images::patch_lines(&result.patch),
            patch: result.patch,
            image,
        })
    }

    fn publish(&mut self) {
        let git;
        let value = if let Some(view) = &self.view {
            &view.patch
        } else {
            git = self.git.patch();
            &git
        };
        let mut patch = value[..value.floor_char_boundary(4100)]
            .replace(|c: char| c.is_control() && c != '\n' && c != '\t', "");
        if patch.len() > 4000 || value.len() > 4100 {
            patch.truncate(patch.floor_char_boundary(4000));
            patch.push_str("\n… truncated");
        }
        if patch != self.published && DIFF.send(&patch).is_ok() {
            self.published = patch;
        }
    }
}

impl Component for Review {
    fn snapshot_config(&self) -> serde_json::Value {
        serde_json::json!({"git_only": self.git_only, "git": self.git.snapshot_config()})
    }

    fn restore_config(&mut self, config: &serde_json::Value) {
        self.git_only = config["git_only"] == true;
        self.git.restore_config(&config["git"]);
    }

    fn ports(&self) -> Ports {
        self.git
            .ports()
            .input(SCREENSHOT)
            .input(TEXT_INPUT)
            .input(LATEST)
            .output(DIFF)
            .output(SCREENSHOT)
    }

    fn tick(&mut self) -> bool {
        let updated = self.update(false);
        (self.view.is_none() && self.git.tick()) || updated
    }

    fn disconnected(&mut self, _: &str) -> bool {
        self.update(true)
    }

    fn message(&mut self, msg: &PortMessage) -> bool {
        let updated = self.update(msg.port.name == "refresh");
        (self.view.is_none() && self.git.message(msg)) || updated
    }

    fn event(&mut self, event: Event) -> bool {
        if super::output::shortcut(&event, &["screenshot", "diff", "file"]) {
            return true;
        }
        if matches!(event, Event::Resize(_, _)) && self.inputs.is_empty() {
            return self.update(false);
        }
        if let Event::Key(key) = &event {
            if key.kind == crossterm::event::KeyEventKind::Release {
                return false;
            }
            match key.code {
                KeyCode::Char('b') => {
                    self.git_only = false;
                    if self.base.take().is_none()
                        && let Some((id, sample)) = self.inputs.last()
                    {
                        match sample.load() {
                            Ok(value) => self.base = Some((id.clone(), value)),
                            Err(e) => {
                                self.view = Some(View::note(e.to_string()));
                                return true;
                            }
                        }
                    }
                    return self.update(true);
                }
                KeyCode::Char('g') => {
                    self.git_only = !self.git_only;
                    return self.update(true);
                }
                _ => {}
            }
        }
        let Some(view) = &self.view else {
            return self.git.event(event);
        };
        match event {
            Event::Key(key) => match key.code {
                KeyCode::Up | KeyCode::Char('k') => self.scroll = self.scroll.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => {
                    self.scroll = (self.scroll + 1).min(view.lines.len().saturating_sub(1))
                }
                KeyCode::Char('r') => return self.update(true),
                _ => return false,
            },
            _ => return false,
        }
        true
    }

    fn render(&mut self, buf: &mut Buffer) {
        self.publish();
        let area = buf.area;
        let [title, body, hint] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let Some(view) = &self.view else {
            self.git.render(buf);
            if !self.inputs.is_empty() && !hint.is_empty() {
                let label = if self.git_only {
                    " g compare "
                } else {
                    " b pin input "
                };
                if hint.width > label.len() as u16 {
                    buf.set_string(
                        hint.right() - label.len() as u16,
                        hint.y,
                        label,
                        Style::default().bg(PANEL).fg(GREEN),
                    );
                }
            }
            return;
        };
        buf.set_style(area, Style::default().bg(PANEL).fg(TEXT));
        Line::from(format!(" {}", view.title))
            .bold()
            .fg(BLUE)
            .render(title, buf);
        if let Some(image) = &view.image {
            images::draw(image, body)
        } else {
            self.scroll = self
                .scroll
                .min(view.lines.len().saturating_sub(body.height.into()));
            super::scrollbar(buf, body, view.lines.len(), body.height.into(), self.scroll);
            for (row, line) in body.rows().zip(view.lines.iter().skip(self.scroll)) {
                line.render(row, buf)
            }
        }
        Line::from(if self.base.is_some() {
            " b unpin   g Git"
        } else {
            " b pin latest   g Git"
        })
        .fg(MUTED)
        .render(hint, buf);
    }
}
