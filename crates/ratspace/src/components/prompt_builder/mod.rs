//! Review connected inputs and optionally submit once to a chosen terminal.
mod context;
mod templates;
mod view;
use super::{
    DIFF, TEXT_INPUT,
    automation::{ERRORS, LATEST},
};
use super::{
    FILE, SCREENSHOT,
    monitor::{BLUE, GREEN, MUTED, PANEL, TEXT},
};
use ratspace_component::prelude::*;
use serde_json::json;

const PROMPT: Port<String> = Port::state("prompt");

#[derive(PartialEq)]
enum Source {
    File(String),
    Image(String),
    Terminal(String, String),
    Text(&'static str, String),
}

#[derive(Default)]
struct Builder {
    help: bool,
    auto_publish: bool,
    draft: String,
    original: Option<String>,
    template: usize,
    cursor: usize,
    sources: Vec<Source>,
    output: Option<super::output::Destination>,
    destinations: Vec<String>,
    target: Option<String>,
    review: Option<String>,
    waiting: Option<&'static str>,
    scroll: u16,
    feedback: String,
}

pub(super) fn run() -> anyhow::Result<()> {
    let mut builder = Builder::default();
    builder.refresh();
    ratspace_component::run(builder)?;
    Ok(())
}

impl Builder {
    fn refresh(&mut self) -> bool {
        let Ok((inputs, output)) = super::output::inputs() else {
            return false;
        };
        let mut sources = vec![];
        let mut destinations = vec![];
        for input in inputs {
            if input.is_terminal() {
                destinations.push(input.id.clone());
                sources.push(Source::Terminal(input.id, input.title));
            }
            for key in ["errors", "diff", "latest", "text"] {
                if let Some(value) = input
                    .state
                    .get(key)
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    sources.push(Source::Text(key, value.into()));
                }
            }
            if input.remote.is_some() {
                continue;
            }
            for key in ["file", "screenshot"] {
                if key == "file"
                    && input
                        .state
                        .get("diff")
                        .is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty()))
                {
                    continue;
                }
                let Some(path) = input
                    .state
                    .get(key)
                    .or_else(|| input.data.get(key))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let png = std::path::Path::new(path)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("png"));
                let item = if key == "file" && !png {
                    Source::File(path.into())
                } else {
                    Source::Image(path.into())
                };
                if !sources.contains(&item) {
                    sources.push(item)
                }
            }
        }
        if let Some(dest) = &output {
            destinations = vec![dest.pane.clone()];
        }
        if output != self.output {
            self.auto_publish = false;
            self.target = destinations.first().cloned();
            self.output = output;
        } else if sources == self.sources && destinations == self.destinations {
            return false;
        }
        if self.destinations.is_empty()
            || self
                .target
                .as_ref()
                .is_some_and(|id| !destinations.contains(id))
        {
            self.auto_publish = false;
            self.target = destinations.first().cloned();
        }
        self.sources = sources;
        self.destinations = destinations;
        self.review = None;
        self.resolve();
        true
    }

    fn title(&self, id: &str) -> &str {
        if let Some(dest) = &self.output
            && dest.pane == id
        {
            return if dest.app.is_some() {
                "Connected app"
            } else {
                "Connected terminal"
            };
        }
        self.sources
            .iter()
            .find_map(|s| match s {
                Source::Terminal(key, name) if key == id => Some(name.as_str()),
                _ => None,
            })
            .filter(|s| !s.is_empty())
            .unwrap_or("Terminal")
    }

    fn resolve(&mut self) {
        if self.help || !self.draft.contains("{{") || !view::complete(&self.draft) {
            return;
        }
        if let Err(e) = self.prepare_review() {
            self.feedback = e.to_string();
            return;
        }
        if self.auto_publish
            && self.review.is_some()
            && let Err(e) = self.confirm()
        {
            self.feedback = e.to_string();
        }
    }

    fn prepare_review(&mut self) -> anyhow::Result<()> {
        self.feedback.clear();
        self.waiting = None;
        self.scroll = 0;
        match context::compose(&self.draft, &self.sources)? {
            context::Composition::Ready(text) => self.review = Some(text),
            context::Composition::Waiting(input) => self.waiting = Some(input),
        }
        Ok(())
    }

    fn confirm(&mut self) -> anyhow::Result<()> {
        let submit = std::mem::take(&mut self.auto_publish);
        self.scroll = 0;
        if let Some(text) = &self.review {
            let (inputs, output) = super::output::inputs()?;
            anyhow::ensure!(output == self.output, "Destination changed. Review again");
            if self.output.is_none()
                && let Some(id) = &self.target
            {
                anyhow::ensure!(
                    inputs.iter().any(|i| i.is_terminal() && i.id == *id),
                    "Destination disconnected"
                );
            }
            PROMPT.send(text)?;
            self.feedback = if let Some(dest) = &self.output
                && self.target.is_some()
            {
                let note = dest.paste(text, false, !submit)?;
                if submit && dest.app.is_none() {
                    workspace::call(
                        "pane.send",
                        &json!({"id":dest.pane,"key":"Enter","visible":true,"output_from":std::env::var("RATSPACE_PANE")?}),
                    )?;
                    "Sent to terminal".into()
                } else {
                    note
                }
            } else if let Some(id) = &self.target {
                workspace::call(
                    "pane.send",
                    &json!({"id":id,"text":text,"paste":true,"visible":true}),
                )?;
                if submit {
                    workspace::call("pane.send", &json!({"id":id,"key":"Enter","visible":true}))?;
                    format!("Sent to {}", self.title(id))
                } else {
                    format!("Pasted in {}", self.title(id))
                }
            } else {
                "Published on prompt".into()
            };
            self.review = None;
        } else {
            self.prepare_review()?;
        }
        Ok(())
    }

    fn cycle(&mut self) -> anyhow::Result<()> {
        let choices = templates::choices()?;
        let original = self.original.get_or_insert_with(|| self.draft.clone());
        self.waiting = None;
        self.draft = choices.get(self.template).unwrap_or(original).clone();
        self.cursor = self.draft.len();
        self.scroll = 0;
        self.template = (self.template + 1) % (choices.len() + 1);
        Ok(())
    }

    fn insert(&mut self, text: &str) {
        let clean: String = text
            .chars()
            .filter(|c| !c.is_control() || *c == '\n')
            .collect();
        if self.draft.len() + clean.len() > 4096 {
            self.feedback = "Draft limit is 4 KiB".into();
            return;
        }
        self.original = None;
        self.template = 0;
        self.draft.insert_str(self.cursor, &clean);
        if self.waiting.is_some() && !view::complete(&self.draft) {
            self.waiting = None;
        }
        self.cursor += clean.len();
        if clean.contains("}}") || clean.ends_with('}') {
            self.resolve();
        }
    }
}

impl Component for Builder {
    fn snapshot_config(&self) -> serde_json::Value {
        json!({"template": self.draft})
    }

    fn restore_config(&mut self, config: &serde_json::Value) {
        if let Some(text) = config["template"].as_str() {
            self.insert(text);
        }
    }

    fn ports(&self) -> Ports {
        Ports::new()
            .input(FILE)
            .input(SCREENSHOT)
            .input(ERRORS)
            .input(LATEST)
            .input(DIFF)
            .input(TEXT_INPUT)
            .output(PROMPT)
    }

    fn message(&mut self, _: &PortMessage) -> bool {
        self.refresh()
    }

    fn disconnected(&mut self, _: &str) -> bool {
        self.refresh()
    }

    fn tick(&mut self) -> bool {
        self.refresh()
    }

    fn event(&mut self, event: Event) -> bool {
        let key = match event {
            Event::FocusGained => return self.refresh(),
            Event::Paste(text) if self.review.is_none() && !self.help => {
                self.insert(&text);
                return true;
            }
            Event::Key(key)
                if key.kind == crossterm::event::KeyEventKind::Release
                    || (key.code == KeyCode::Enter
                        && key.kind == crossterm::event::KeyEventKind::Repeat) =>
            {
                return false;
            }
            Event::Key(key) => key,
            Event::Mouse(m) if m.kind == MouseEventKind::ScrollDown => {
                KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)
            }
            Event::Mouse(m) if m.kind == MouseEventKind::ScrollUp => {
                KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)
            }
            _ => return false,
        };
        if key.code == KeyCode::F(1)
            || (key.code == KeyCode::Char('?')
                && (self.help || self.draft.is_empty() || self.review.is_some()))
            || (self.help && key.code == KeyCode::Esc)
        {
            self.help = !self.help;
            self.scroll = 0;
            self.auto_publish = false;
            return true;
        }
        if self.help {
            match key.code {
                KeyCode::Down | KeyCode::Char('j') => self.scroll = self.scroll.saturating_add(1),
                KeyCode::Up | KeyCode::Char('k') => self.scroll = self.scroll.saturating_sub(1),
                _ => return false,
            }
            return true;
        }
        self.feedback.clear();
        match key.code {
            KeyCode::Char('p')
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && key.kind == crossterm::event::KeyEventKind::Press =>
            {
                if self.output.as_ref().is_some_and(|dest| dest.app.is_some()) {
                    self.feedback = "Enter pastes into the app without submitting".into();
                } else if self.target.is_none() {
                    self.feedback = "Connect a terminal first".into();
                } else {
                    self.auto_publish = !self.auto_publish;
                    if self.auto_publish
                        && self.review.is_some()
                        && let Err(e) = self.confirm()
                    {
                        self.feedback = e.to_string();
                    }
                }
            }
            KeyCode::Char('t') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.review = None;
                self.auto_publish = false;
                if let Err(e) = self.cycle() {
                    self.feedback = e.to_string()
                } else {
                    self.resolve()
                }
            }
            KeyCode::Enter
                if key.modifiers.contains(KeyModifiers::SHIFT) && self.review.is_none() =>
            {
                self.insert("\n")
            }
            KeyCode::Enter => {
                if let Err(e) = self.confirm() {
                    self.feedback = e.to_string()
                }
            }
            KeyCode::Esc => {
                self.auto_publish = false;
                self.review = None;
                self.scroll = 0
            }
            KeyCode::Tab if !self.destinations.is_empty() => {
                self.auto_publish = false;
                let i = self
                    .destinations
                    .iter()
                    .position(|d| Some(d) == self.target.as_ref());
                self.target = i
                    .map_or_else(
                        || self.destinations.first(),
                        |i| self.destinations.get(i + 1),
                    )
                    .cloned();
            }
            KeyCode::Down => self.scroll = self.scroll.saturating_add(1),
            KeyCode::Up => self.scroll = self.scroll.saturating_sub(1),
            _ if self.review.is_some() => return false,
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.insert(&c.to_string())
            }
            KeyCode::Home => {
                self.cursor = 0;
                self.scroll = 0
            }
            KeyCode::End => self.cursor = self.draft.len(),
            KeyCode::Left => {
                self.cursor = self
                    .draft
                    .floor_char_boundary(self.cursor.saturating_sub(1))
            }
            KeyCode::Right => self.cursor = self.draft.ceil_char_boundary(self.cursor + 1),
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor = self.draft.floor_char_boundary(self.cursor - 1);
                self.draft.remove(self.cursor);
                self.waiting = None;
            }
            KeyCode::Delete if self.cursor < self.draft.len() => {
                self.draft.remove(self.cursor);
                self.waiting = None;
            }
            _ => return false,
        }
        true
    }

    fn render(&mut self, buf: &mut Buffer) {
        let area = buf.area;
        buf.set_style(area, Style::default().bg(PANEL).fg(TEXT));
        let [title, context, body, feedback, hint] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        if self.help {
            view::help(buf, &mut self.scroll);
            return;
        }
        let reviewing = self.review.is_some();
        let label = if reviewing { "Review" } else { "Compose" };
        Line::from(format!(
            " {label} → {}",
            self.target
                .as_deref()
                .map(|id| self.title(id))
                .unwrap_or("publish only")
        ))
        .bold()
        .fg(BLUE)
        .render(title, buf);
        let mut labels = self
            .sources
            .iter()
            .map(|s| match s {
                Source::Terminal(id, _) => self.title(id).to_owned(),
                Source::Text(name, _) => name.to_string(),
                Source::Image(_) => "PNG".to_owned(),
                Source::File(path) => std::path::Path::new(path)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .replace(char::is_control, ""),
            })
            .collect::<Vec<_>>();
        labels.sort_by_key(|s| s != "PNG");
        let summary = if labels.is_empty() {
            "Connect a terminal, file or capture".to_owned()
        } else {
            labels.join(" · ")
        };
        Line::from(format!(" {summary}"))
            .fg(MUTED)
            .render(context, buf);
        let mut draft;
        let text = if let Some(review) = &self.review {
            review.as_str()
        } else {
            draft = self.draft.clone();
            draft.insert(self.cursor, '▏');
            &draft
        };
        let paragraph = Paragraph::new(if reviewing {
            Text::from(text)
        } else {
            view::highlight(text)
        })
        .wrap(widgets::Wrap { trim: false });
        if !body.is_empty() {
            let end = paragraph
                .line_count(body.width)
                .saturating_sub(body.height.into()) as u16;
            if !reviewing && self.cursor == self.draft.len() {
                self.scroll = end
            }
            self.scroll = self.scroll.min(end);
            paragraph.scroll((self.scroll, 0)).render(body, buf);
            super::scrollbar(
                buf,
                body,
                usize::from(end) + usize::from(body.height),
                body.height.into(),
                self.scroll.into(),
            );
        }
        let mut status = Line::from(" ");
        if self.auto_publish {
            status.push_span("Auto-publish once".fg(GREEN));
            if self.waiting.is_some() || !self.feedback.is_empty() {
                status.push_span(" · ".fg(MUTED));
            }
        }
        if self.feedback.is_empty()
            && let Some(input) = self.waiting
        {
            status.push_span(format!("Waiting for {input}").fg(MUTED));
        } else {
            status.push_span(self.feedback.as_str().fg(GREEN));
        }
        status.render(feedback, buf);
        let hint_text = if reviewing {
            if self.target.is_some() {
                " ↵ paste  ctrl+p send  esc edit  ? help".to_owned()
            } else {
                " ↵ publish   esc edit   ? help".to_owned()
            }
        } else {
            let help = if self.draft.is_empty() { "?" } else { "F1" };
            let mut hint = format!(" {help} help  ctrl+t templates  ↵ review");
            if area.width >= 68 {
                hint.push_str("  Tab target  ctrl+p auto-publish");
            }
            hint
        };
        Line::from(hint_text).fg(MUTED).render(hint, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn question_mark_is_punctuation_inside_a_draft() {
        let mut builder = Builder::default();
        let press = |key| Event::Key(KeyEvent::new(key, KeyModifiers::NONE));
        builder.event(press(KeyCode::Char('?')));
        assert!(builder.help);
        builder.event(press(KeyCode::Esc));
        builder.insert("Why");
        builder.event(press(KeyCode::Char('?')));
        assert_eq!(builder.draft, "Why?");
        builder.event(press(KeyCode::F(1)));
        assert!(builder.help);
    }
}
