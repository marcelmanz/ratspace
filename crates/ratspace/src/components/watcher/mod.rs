//! An editor save can involve several renames. Emit a single batch per burst.
mod tester;
mod watch;
use super::{
    automation::{CHANGED, ROOT, directory, status},
    monitor::{BLUE, GREEN, MUTED, PANEL, TEXT},
};
use ratspace_component::{EventSender, prelude::*};
use std::{collections::VecDeque, path::PathBuf};

enum Wake {
    Matches(Result<VecDeque<String>, String>),
    Ready,
    CheckDirectory,
    Saved(Vec<PathBuf>),
    Failed(String),
}

struct Watcher {
    events: EventSender<(u64, Wake)>,
    generation: u64,
    watch: Option<watch::Handle>,
    root: PathBuf,
    pattern: String,
    select_all: bool,
    offset: usize,
    tester: tester::Tester,
    history: VecDeque<String>,
    message: String,
}

pub(super) fn run() -> anyhow::Result<()> {
    let root = directory().unwrap_or(std::env::current_dir()?);
    ratspace_component::run_with_events(
        |events| {
            let mut watcher = Watcher {
                tester: tester::start(events.clone()),
                offset: 0,
                root,
                events,
                watch: None,
                generation: 0,
                pattern: "**/*".into(),
                select_all: true,
                history: VecDeque::new(),
                message: String::new(),
            };
            watcher.test();
            watcher
        },
        Watcher::wake,
    )?;
    Ok(())
}

impl Watcher {
    fn follow_directory(&mut self) -> bool {
        if let Some(root) = directory()
            && root != self.root
        {
            let _ = workspace::set_title(&root.to_string_lossy());
            self.root = root;
            self.history.clear();
            if self.watch.is_some() {
                self.start();
            } else {
                self.test()
            }
            return true;
        }
        false
    }

    fn test(&mut self) {
        self.offset = 0;
        self.generation += 1;
        self.history.clear();
        self.message = "Matching…".into();
        let _ = self
            .tester
            .send((self.generation, self.root.clone(), self.pattern.clone()));
    }

    fn start(&mut self) {
        self.select_all = false;
        self.history.clear();
        self.offset = 0;
        self.generation += 1;
        self.watch = None;
        match watch::start(
            self.root.clone(),
            &self.pattern,
            self.generation,
            self.events.clone(),
        ) {
            Ok(handle) => {
                self.watch = Some(handle);
                self.message = "Scanning...".into()
            }
            Err(e) => self.message = e.to_string(),
        }
    }

    fn wake(&mut self, (generation, event): (u64, Wake)) -> bool {
        if generation != self.generation
            || (self.watch.is_none() && !matches!(event, Wake::Matches(_)))
        {
            return false;
        }
        if matches!(event, Wake::CheckDirectory | Wake::Saved(_)) && self.follow_directory() {
            return true;
        }
        match event {
            Wake::Matches(result) => match result {
                Ok(matches) => {
                    self.message = format!(
                        "{}{} matches",
                        matches.len(),
                        if matches.len() == 100 { "+" } else { "" }
                    );
                    self.history = matches;
                }
                Err(e) => self.message = e,
            },
            Wake::CheckDirectory => return false,
            Wake::Ready => {
                self.message = match ROOT.send(&self.root.to_string_lossy().into_owned()) {
                    Ok(_) => {
                        status("Watcher", "clear", "");
                        "Watching".into()
                    }
                    Err(e) => e.to_string(),
                }
            }
            Wake::Saved(paths) => {
                let mut changed = Vec::new();
                let mut bytes = 2;
                for path in &paths {
                    let rel = path
                        .strip_prefix(&self.root)
                        .unwrap_or(path)
                        .to_string_lossy();
                    self.history.push_front(rel.replace(char::is_control, " "));
                    self.history.truncate(40);
                    let path = path.to_string_lossy();
                    bytes += serde_json::to_string(&path).map_or(8192, |s| s.len() + 1);
                    if bytes <= 8100 {
                        changed.push(path);
                    }
                }
                self.message = match CHANGED.send(&serde_json::json!(changed)) {
                    Ok(receipt) if receipt.dropped > 0 => {
                        "Watching · a subscriber missed this save".into()
                    }
                    Ok(_) if paths.len() != changed.len() || paths.len() == 128 => {
                        "Watching · large batch truncated".into()
                    }
                    Ok(_) => format!("Watching · {} changed", paths.len()),
                    Err(e) => e.to_string(),
                };
                if let Some(file) = self.history.front() {
                    status(
                        "Watcher",
                        "done",
                        &format!("{file} · {} changed", paths.len()),
                    );
                }
            }
            Wake::Failed(e) => {
                status("Watcher", "error", &e);
                self.watch = None;
                self.message = e
            }
        }
        true
    }
}

impl Component for Watcher {
    fn snapshot_config(&self) -> serde_json::Value {
        serde_json::json!({"pattern": self.pattern, "watching": self.watch.is_some()})
    }

    fn restore_config(&mut self, config: &serde_json::Value) {
        let Some(pattern) = config["pattern"]
            .as_str()
            .filter(|s| s.len() <= 512 && !s.chars().any(char::is_control))
        else {
            return;
        };
        self.pattern = pattern.into();
        self.select_all = false;
        if config["watching"] == true {
            self.start();
        } else {
            self.test();
        }
    }

    fn ports(&self) -> Ports {
        Ports::new().output(ROOT).output(CHANGED)
    }

    fn tick(&mut self) -> bool {
        self.watch.is_none() && self.follow_directory()
    }

    fn event(&mut self, event: Event) -> bool {
        if super::output::shortcut(&event, &["root"]) {
            return true;
        }
        if let Event::Mouse(mouse) = event {
            match mouse.kind {
                MouseEventKind::ScrollDown => self.offset = self.offset.saturating_add(3),
                MouseEventKind::ScrollUp => self.offset = self.offset.saturating_sub(3),
                _ => return false,
            }
            return true;
        }
        let Event::Key(key) = event else { return false };
        if key.kind == crossterm::event::KeyEventKind::Release {
            return false;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Enter if self.watch.is_some() => {
                self.watch = None;
                status("Watcher", "clear", "");
                self.test();
                return true;
            }
            KeyCode::Enter => {
                self.tick();
                self.start();
                return true;
            }
            _ if self.watch.is_some() => return false,
            KeyCode::Up => {
                self.offset = self.offset.saturating_sub(1);
                return true;
            }
            KeyCode::Down => {
                self.offset += 1;
                return true;
            }
            KeyCode::Backspace if self.select_all => self.pattern.clear(),
            KeyCode::Backspace => {
                if self.pattern.pop().is_none() {
                    return false;
                }
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.pattern.clear()
            }
            KeyCode::Char(c) if self.pattern.len() + c.len_utf8() <= 512 => {
                if self.select_all {
                    self.pattern.clear();
                }
                self.pattern.push(c);
            }
            _ => return false,
        }
        self.select_all = false;
        self.test();
        true
    }

    fn render(&mut self, buf: &mut Buffer) {
        let area = buf.area;
        buf.set_style(area, Style::default().bg(PANEL).fg(TEXT));
        let [pattern, state, body, keys] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let mut field = Line::from(" ");
        if self.select_all {
            field.push_span(self.pattern.as_str().bg(BLUE).fg(PANEL).bold());
        } else {
            field.push_span(self.pattern.as_str().fg(BLUE).bold());
            if self.watch.is_none() {
                field.push_span("▏".fg(BLUE).bold());
            }
            if self.pattern.is_empty() {
                field.push_span("All files".fg(MUTED));
            }
        }
        field.render(pattern, buf);
        Line::from(format!(" {}", self.message))
            .fg(GREEN)
            .render(state, buf);
        self.offset = self
            .offset
            .min(self.history.len().saturating_sub(body.height.into()));
        Paragraph::new(
            self.history
                .iter()
                .skip(self.offset)
                .take(body.height.into())
                .map(|s| Line::from(format!(" {s}")))
                .collect::<Vec<_>>(),
        )
        .render(body, buf);
        super::scrollbar(
            buf,
            body,
            self.history.len(),
            body.height.into(),
            self.offset,
        );
        Line::from(if self.watch.is_some() {
            " ↵ pause and edit"
        } else {
            " ↵ watch   ctrl+u clear   ! exclude"
        })
        .fg(MUTED)
        .render(keys, buf);
    }
}
