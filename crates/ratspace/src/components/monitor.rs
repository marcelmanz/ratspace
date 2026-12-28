//! Shared two-line list for source-aware workspace components.
use crate::terminal::status::Report;
use ratspace_component::prelude::*;
use serde::Deserialize;
use serde_json::json;

pub(super) const MUTED: Color = Color::Rgb(151, 168, 189);
pub(super) const GREEN: Color = Color::Rgb(154, 204, 164);
pub(super) const BLUE: Color = Color::Rgb(147, 193, 240);
pub(crate) const PANEL: Color = Color::Rgb(22, 31, 46);
pub(super) const SELECTED: Color = Color::Rgb(41, 58, 79);
pub(super) const TEXT: Color = Color::Rgb(213, 223, 236);

#[derive(Deserialize)]
pub(super) struct Snapshot {
    pub session: Option<String>,
    pub panes: Vec<Pane>,
    pub apps: Vec<App>,
}

#[derive(Deserialize)]
pub(super) struct Pane {
    #[serde(default)]
    pub title: String,
    pub id: String,
    pub pid: Option<u32>,
    pub approval: Option<super::notifications::Approval>,
    pub statuses: Vec<Report>,
}

#[derive(Deserialize)]
pub(super) struct App {
    pub title: Option<String>,
    pub id: String,
    pub pid: Option<u32>,
    pub pane: Option<String>,
    pub app_id: Option<String>,
    pub frontmost: bool,
}

impl Snapshot {
    pub fn title(&self, id: &str) -> &str {
        let Some(pane) = self.panes.iter().find(|p| p.id == id) else {
            return "Terminal";
        };
        self.app(pane)
            .and_then(|a| {
                a.title
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or(a.app_id.as_deref())
            })
            .or_else(|| pane.title.split_once(" • ").map(|(name, _)| name))
            .unwrap_or(if pane.title.is_empty() {
                "Terminal"
            } else {
                &pane.title
            })
    }

    pub fn app(&self, pane: &Pane) -> Option<&App> {
        self.apps
            .iter()
            .find(|app| app.frontmost && app.pane.as_ref() == Some(&pane.id))
    }
}

#[derive(PartialEq)]
pub(super) struct Row {
    pub review: Option<super::notifications::Kind>,
    pub key: String,
    pub target: String,
    pub color: Color,
    pub label: String,
    pub value: String,
    pub detail: String,
}

type Rows = anyhow::Result<Vec<Row>>;

enum Source {
    Costs(super::costs::Tracker),
    Notifications,
    Processes,
    Ports,
    Project {
        list: fn(&std::path::Path) -> Rows,
        open: fn(&str) -> anyhow::Result<()>,
    },
}

struct Monitor {
    empty: &'static str,
    source: Source,
    scope: Scope,
    detached: bool,
    context: String,
    rows: Vec<Row>,
    selected: usize,
    offset: usize,
    visible: usize,
    first_row: u16,
    error: Option<String>,
    watch: Option<super::worktrees::Changes>,
    review: Option<super::notifications::Review>,
    settings: Option<super::notifications::Settings>,
    settings_x: Option<u16>,
    preview_events: Option<ratspace_component::EventSender<()>>,
}

pub(super) fn notifications() -> anyhow::Result<()> {
    start("No notifications yet", Source::Notifications)
}

pub(super) fn system(ports: bool) -> anyhow::Result<()> {
    start(
        "",
        if ports {
            Source::Ports
        } else {
            Source::Processes
        },
    )
}

pub(super) fn costs() -> anyhow::Result<()> {
    start(
        "Run Codex or Claude Code to track usage",
        Source::Costs(Default::default()),
    )
}

pub(super) fn project(
    empty: &'static str,
    list: fn(&std::path::Path) -> Rows,
    open: fn(&str) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    start(empty, Source::Project { list, open })
}

fn start(empty: &'static str, source: Source) -> anyhow::Result<()> {
    let mut monitor = Monitor {
        empty,
        source,
        scope: Scope::current(),
        detached: false,
        context: String::new(),
        rows: vec![],
        selected: 0,
        offset: 0,
        visible: 0,
        first_row: 1,
        error: None,
        watch: None,
        review: None,
        settings: None,
        settings_x: None,
        preview_events: None,
    };
    if matches!(
        monitor.source,
        Source::Project { .. } | Source::Notifications
    ) {
        ratspace_component::run_with_events(
            |events| {
                if matches!(monitor.source, Source::Notifications) {
                    monitor.preview_events = Some(events);
                } else {
                    monitor.watch = Some(super::worktrees::Changes::new(events));
                }
                monitor.refresh();
                monitor
            },
            |monitor, ()| monitor.settings.is_some() || monitor.refresh(),
        )?;
    } else {
        monitor.refresh();
        ratspace_component::run(monitor)?;
    }
    Ok(())
}

impl Monitor {
    fn read(&mut self) -> anyhow::Result<(String, Vec<Row>)> {
        if let Source::Project { list, .. } = self.source {
            let mut dirs = vec![];
            if self.scope == Scope::Pane {
                for input in workspace::inputs()? {
                    if let Some(path) = input.cwd
                        && !dirs.contains(&path)
                    {
                        dirs.push(path)
                    }
                }
            }
            if dirs.is_empty() {
                dirs.push(std::env::current_dir()?);
            }
            if let Some(watch) = &mut self.watch {
                watch.follow(&dirs);
            }
            let title = if dirs.len() > 1 {
                format!("{} folders", dirs.len())
            } else {
                dirs[0].to_string_lossy().into_owned()
            };
            if self.context != title {
                let _ = workspace::set_title(&title);
            }
            let context = title;
            let mut rows = vec![];
            let mut keys = rustc_hash::FxHashSet::default();
            for path in dirs {
                rows.extend(
                    list(&path)?
                        .into_iter()
                        .filter(|row| keys.insert(row.key.clone())),
                );
            }
            return Ok((context, rows));
        }
        let snapshot: Snapshot = serde_json::from_value(self.scope.snapshot()?)?;
        self.detached = self.scope == Scope::Workspace && workspace::inputs()?.is_empty();
        let mut context = match self.scope {
            Scope::Workspace => "Workspace".to_owned(),
            Scope::Pane if snapshot.panes.len() > 1 => format!("{} panes", snapshot.panes.len()),
            Scope::Pane => {
                let Some(pane) = snapshot.panes.first() else {
                    anyhow::bail!("Connect a pane in Space to see updates.");
                };
                snapshot.title(&pane.id).replace(char::is_control, "")
            }
        };
        let rows = match &mut self.source {
            Source::Notifications => super::notifications::rows(&snapshot, self.scope)?,
            Source::Processes => {
                self.empty = "No live processes";
                context = format!("Processes · {context}   p ports");
                super::processes::rows(&snapshot, self.scope)?
            }
            Source::Ports => {
                self.empty = "No open TCP or UDP sockets";
                context = format!("Ports · {context}   p processes");
                super::ports::rows(&snapshot, self.scope)?
            }
            Source::Costs(tracker) => {
                if let Some(session) = &snapshot.session {
                    context = format!("{session} · {context}");
                }
                tracker.rows(&snapshot, self.scope)?
            }
            Source::Project { .. } => unreachable!(),
        };
        Ok((context, rows))
    }

    fn refresh(&mut self) -> bool {
        let detached = self.detached;
        let empty = self.empty;
        let (context, rows, error) = match self.read() {
            Ok((context, rows)) => (context, rows, None),
            Err(error) => (String::new(), vec![], Some(error.to_string())),
        };
        if let Source::Costs(tracker) = &self.source {
            self.empty = tracker.empty;
        }
        if self.detached == detached
            && self.empty == empty
            && self.rows == rows
            && self.context == context
            && self.error == error
        {
            return false;
        }
        if matches!(self.source, Source::Costs(_)) && error.is_none() && self.rows != rows {
            super::costs::notify_changes(&self.rows, &rows);
        }
        // Follow incoming desktop messages at the top. Keep a scrolled selection stable.
        self.selected = if matches!(self.source, Source::Notifications)
            && self.selected == 0
            && self.review.is_none()
        {
            0
        } else {
            self.rows
                .get(self.selected)
                .and_then(|old| rows.iter().position(|row| row.key == old.key))
                .unwrap_or(0)
        };
        if self
            .review
            .as_ref()
            .is_some_and(|r| !rows.iter().any(|row| r.matches(row)))
        {
            self.review = None;
        }
        self.context = context;
        self.rows = rows;
        self.error = error;
        true
    }

    fn toggle(&mut self) {
        if self.detached || matches!(self.source, Source::Project { .. }) {
            return;
        }
        let scope = match self.scope {
            Scope::Pane => Scope::Workspace,
            Scope::Workspace => Scope::Pane,
        };
        if let Err(error) = scope.activate() {
            self.error = Some(error.to_string());
            return;
        }
        self.scope = scope;
        self.offset = 0;
        self.selected = 0;
        self.rows.clear();
        self.refresh();
    }

    fn settings(&mut self) {
        let Some(events) = self.preview_events.clone() else {
            return;
        };
        match super::notifications::Settings::open(events) {
            Ok(settings) => self.settings = Some(settings),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn jump(&mut self) {
        if let Some(row) = self.rows.get(self.selected) {
            if let Some(kind) = &row.review {
                self.review = Some(super::notifications::Review::new(kind, row));
                return;
            }
            if row.target.is_empty() {
                return;
            }
            if let Source::Project { open, .. } = self.source {
                self.error = open(&row.target).err().map(|e| e.to_string());
                return;
            }
            let method = if row.target.starts_with("app-") {
                "app.focus"
            } else {
                "pane.focus"
            };
            self.error = workspace::call(method, &json!({"id": row.target}))
                .err()
                .map(|e| e.to_string());
        }
    }
}

impl Component for Monitor {
    fn snapshot_config(&self) -> serde_json::Value {
        match self.source {
            Source::Processes | Source::Ports => {
                serde_json::json!({"ports": matches!(self.source, Source::Ports)})
            }
            _ => serde_json::Value::Null,
        }
    }

    fn restore_config(&mut self, config: &serde_json::Value) {
        if matches!(self.source, Source::Processes | Source::Ports)
            && let Some(ports) = config["ports"].as_bool()
        {
            self.source = if ports {
                Source::Ports
            } else {
                Source::Processes
            };
            self.refresh();
        }
    }

    fn tick(&mut self) -> bool {
        self.refresh()
    }

    fn event(&mut self, event: Event) -> bool {
        if let Some(settings) = &mut self.settings {
            if settings.event(event) {
                self.settings = None;
                self.refresh();
            }
            return true;
        }
        if let Some(review) = &mut self.review {
            if let Some(result) = review.event(event) {
                self.review = None;
                self.refresh();
                if let Err(error) = result {
                    self.error = Some(error.to_string())
                }
            }
            return true;
        }
        let last = self.rows.len().saturating_sub(1);
        match event {
            Event::Key(key) if key.kind != crossterm::event::KeyEventKind::Release => {
                match key.code {
                    KeyCode::Char('p') => {
                        self.source = match self.source {
                            Source::Processes => Source::Ports,
                            Source::Ports => Source::Processes,
                            _ => return false,
                        };
                        self.rows.clear();
                        self.selected = 0;
                        self.offset = 0;
                        self.refresh();
                    }
                    KeyCode::Char('s') if matches!(self.source, Source::Notifications) => {
                        self.settings()
                    }
                    KeyCode::Tab => self.toggle(),
                    KeyCode::Char('r') => return self.refresh(),
                    KeyCode::Up | KeyCode::Char('k') => {
                        self.selected = self.selected.saturating_sub(1)
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        self.selected = (self.selected + 1).min(last)
                    }
                    KeyCode::Home => self.selected = 0,
                    KeyCode::End => self.selected = last,
                    KeyCode::Char('d') if key.kind == crossterm::event::KeyEventKind::Press => {
                        let Some(kind) = self
                            .rows
                            .get(self.selected)
                            .and_then(|row| row.review.as_ref())
                        else {
                            return false;
                        };
                        let Some(result) = kind.dismiss() else {
                            return false;
                        };
                        self.refresh();
                        if let Err(e) = result {
                            self.error = Some(e.to_string())
                        }
                    }
                    KeyCode::Enter if key.kind == crossterm::event::KeyEventKind::Press => {
                        self.jump()
                    }
                    _ => return false,
                }
            }
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => self.selected = self.selected.saturating_sub(1),
                MouseEventKind::ScrollDown => self.selected = (self.selected + 1).min(last),
                MouseEventKind::Down(MouseButton::Left) if mouse.row == 0 => {
                    if self.settings_x.is_some_and(|x| mouse.column >= x) {
                        self.settings();
                    } else {
                        self.toggle();
                    }
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    if mouse.row < self.first_row {
                        return false;
                    }
                    let index = self.offset + usize::from(mouse.row - self.first_row) / 2;
                    if index >= self.rows.len() || index >= self.offset + self.visible {
                        return false;
                    }
                    self.selected = index;
                    self.jump();
                }
                _ => return false,
            },
            Event::FocusGained => return self.refresh(),
            _ => return false,
        }
        true
    }

    fn render(&mut self, buf: &mut Buffer) {
        self.visible = 0;
        let area = buf.area;
        if area.is_empty() {
            return;
        }
        buf.set_style(area, Style::default().bg(PANEL).fg(TEXT));
        if let Some(settings) = &mut self.settings {
            settings.render(buf);
            return;
        }
        if let Some(review) = &mut self.review {
            review.render(buf);
            return;
        }
        let mut lines = area.rows();
        let header = lines.next().unwrap();
        let toggle = if self.detached {
            ""
        } else if matches!(self.source, Source::Project { .. }) {
            " ↵ Open "
        } else {
            " Tab ⇄ "
        };
        let settings_width = if matches!(self.source, Source::Notifications) && area.width >= 12 {
            if area.width >= 30 { 12 } else { 3 }
        } else {
            0
        };
        let [title, hint, settings] = Layout::horizontal([
            Constraint::Fill(1),
            Constraint::Length(if area.width > 20 { 8 } else { 0 }),
            Constraint::Length(settings_width),
        ])
        .areas(header);
        self.settings_x = (settings_width > 0).then_some(settings.x);
        if settings_width > 0 {
            Line::from(if settings_width == 3 {
                " s "
            } else {
                " s Settings "
            })
            .fg(BLUE)
            .render(settings, buf);
        }
        Line::from(vec![
            " ".into(),
            if matches!(self.source, Source::Project { .. }) {
                "Git branches"
            } else {
                self.context.as_str()
            }
            .fg(BLUE),
        ])
        .render(title, buf);
        if area.width > 20 {
            Line::from(toggle)
                .fg(MUTED)
                .right_aligned()
                .render(hint, buf);
        }
        if let Some(error) = &self.error {
            Paragraph::new(format!(" {error}"))
                .fg(MUTED)
                .wrap(widgets::Wrap { trim: false })
                .render(
                    Rect::new(0, 1, area.width, area.height.saturating_sub(1)),
                    buf,
                );
            return;
        }
        if self.rows.is_empty() {
            Paragraph::new(self.empty)
                .fg(MUTED)
                .wrap(widgets::Wrap { trim: true })
                .render(
                    Rect::new(
                        1,
                        1,
                        area.width.saturating_sub(2),
                        area.height.saturating_sub(1),
                    ),
                    buf,
                );
            return;
        }
        self.first_row = 1;
        if let Source::Costs(tracker) = &self.source {
            let height = tracker.chart(buf, &self.rows);
            self.first_row += height;
            for _ in 0..height {
                lines.next();
            }
        }
        let count = usize::from(area.height.saturating_sub(self.first_row) / 2).max(1);
        self.visible = count;
        self.offset = self
            .offset
            .min(self.rows.len().saturating_sub(count))
            .clamp((self.selected + 1).saturating_sub(count), self.selected);
        for (index, row) in self.rows.iter().enumerate().skip(self.offset).take(count) {
            let Some(top) = lines.next() else { break };
            let bg = if index == self.selected {
                SELECTED
            } else {
                PANEL
            };
            let value = Line::from(format!("{} ", row.value)).fg(row.color);
            let width = top
                .width
                .saturating_sub(value.width().min(top.width as usize / 2) as u16);
            buf.set_style(top, Style::default().bg(bg));
            Line::from(format!(" {}", row.label)).bold().render(
                Rect {
                    width: width.saturating_sub(1),
                    ..top
                },
                buf,
            );
            value.right_aligned().render(
                Rect {
                    x: width,
                    width: top.width - width,
                    ..top
                },
                buf,
            );
            if let Some(bottom) = lines.next() {
                buf.set_style(bottom, Style::default().bg(bg));
                Line::from(format!(" {}", row.detail))
                    .fg(MUTED)
                    .render(bottom, buf);
            }
        }
        super::scrollbar(
            buf,
            Rect::new(
                area.x,
                self.first_row,
                area.width,
                area.height.saturating_sub(self.first_row),
            ),
            self.rows.len(),
            count,
            self.offset,
        );
    }
}
