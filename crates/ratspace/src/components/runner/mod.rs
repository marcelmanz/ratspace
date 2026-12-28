//! Run only a locally confirmed command. Input payloads never become shell code.
mod job;
use super::{
    automation::*,
    monitor::{BLUE, GREEN, MUTED, PANEL, TEXT},
};
use job::Job;
use ratspace_component::{EventSender, prelude::*};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::mpsc::Sender,
    time::{Duration, Instant},
};

const RUN: Port<()> = Port::signal("run");
const STDOUT: Port<String> = Port::stream("stdout");
const STDERR: Port<String> = Port::stream("stderr");
const PRESETS: &[&str] = &[
    "cargo test",
    "cargo check",
    "cargo clippy",
    "cargo fmt --check",
    "npm test",
    "npm run build",
    "npm run lint",
    "python -m pytest",
    "go test ./...",
    "make test",
    "git status --short",
    "",
];
const PERIODS: [u64; 5] = [0, 5, 30, 60, 300];

#[derive(Clone, Copy)]
enum Output {
    Stdout,
    Stderr,
}

enum Wake {
    Data(Output, String),
    Closed,
    Timer,
}

struct Runner {
    events: EventSender<Wake>,
    timer: Sender<Duration>,
    command: String,
    root: PathBuf,
    preset: usize,
    editing: bool,
    job: Option<Job>,
    started: Instant,
    auto_run: bool,
    pending: bool,
    period: usize,
    saved_period: Option<usize>,
    due: Option<Instant>,
    stdout: String,
    stderr: String,
    history: VecDeque<String>,
    result: String,
    failed: bool,
    scroll: usize,
    show_history: bool,
    last_draw: Instant,
}

pub(super) fn run() -> anyhow::Result<()> {
    let root = directory().unwrap_or(std::env::current_dir()?);
    ratspace_component::run_with_events(
        |events| Runner {
            timer: job::clock(events.clone()),
            events,
            command: String::new(),
            root,
            preset: 0,
            editing: true,
            job: None,
            started: Instant::now(),
            auto_run: false,
            pending: false,
            period: 0,
            saved_period: None,
            due: None,
            stdout: String::new(),
            stderr: String::new(),
            history: VecDeque::new(),
            failed: false,
            result: "Type a command or press Tab for presets".into(),
            scroll: 0,
            show_history: false,
            last_draw: Instant::now(),
        },
        Runner::wake,
    )?;
    Ok(())
}

impl Runner {
    fn stop_automation(&mut self) {
        self.auto_run = false;
        self.pending = false;
        self.period = 0;
        self.saved_period = None;
        self.due = None;
    }

    fn schedule(&mut self) {
        self.due =
            (self.period != 0).then(|| Instant::now() + Duration::from_secs(PERIODS[self.period]));
        if let Some(due) = self.due {
            let _ = self
                .timer
                .send(due.saturating_duration_since(Instant::now()));
        }
    }

    fn start(&mut self) {
        if self.command.trim().is_empty() {
            return;
        }
        if self.job.is_some() {
            self.pending = true;
            return;
        }
        if let Some(root) = directory()
            && root != self.root
        {
            self.stop_automation();
            let _ = workspace::set_title(&root.to_string_lossy());
            self.root = root;
            self.result = "Directory changed · confirm with Enter".into();
            return;
        }
        self.due = None;
        self.editing = false;
        self.show_history = false;
        self.scroll = 0;
        match Job::spawn(&self.command, &self.root, &self.events) {
            Ok(job) => {
                self.job = Some(job);
                self.started = Instant::now();
                self.stdout.clear();
                self.stderr.clear();
                self.failed = false;
                self.result = "Running".into();
                status("Runner", "working", &self.command);
            }
            Err(err) => {
                self.failed = true;
                self.result = err.to_string();
                self.stop_automation();
                status("Runner", "error", &self.result);
            }
        }
    }

    fn wake(&mut self, event: Wake) -> bool {
        match event {
            Wake::Data(kind, ref chunk) => {
                let (buffer, port) = match kind {
                    Output::Stdout => (&mut self.stdout, STDOUT),
                    Output::Stderr => (&mut self.stderr, STDERR),
                };
                let first = buffer.is_empty();
                buffer.push_str(chunk);
                if buffer.len() > 32768 {
                    buffer.drain(..buffer.ceil_char_boundary(buffer.len() - 16384));
                }
                let mut rest = chunk.as_str();
                let mut batch = Vec::new();
                while !rest.is_empty() {
                    let (part, next) = rest.split_at(rest.floor_char_boundary(1300));
                    batch.push(part.to_string());
                    rest = next;
                }
                let _ = port.send_batch(&batch);
                if !first && self.last_draw.elapsed() < Duration::from_millis(50) {
                    return false;
                }
                self.last_draw = Instant::now();
            }
            Wake::Closed => {
                if let Some(job) = &mut self.job {
                    job.close_pipe()
                }
            }
            Wake::Timer => {
                if self.due.is_some_and(|t| t <= Instant::now()) {
                    self.start();
                }
            }
        }
        if let Some(job) = &mut self.job {
            if let Some(code) = job.done() {
                let cancelled = job.cancelled;
                self.job = None;
                let label = if cancelled {
                    "Cancelled".to_owned()
                } else {
                    format!("Exit {code}")
                };
                self.failed = !cancelled && code != 0;
                self.result = format!("{label} · {:.2}s", self.started.elapsed().as_secs_f32());
                self.history
                    .push_front(format!("{}  {}", self.result, self.command));
                self.history.truncate(20);
                let state = if cancelled {
                    "idle"
                } else if code == 0 {
                    "done"
                } else {
                    "error"
                };
                status(
                    "Runner",
                    state,
                    &format!("{} · {}", self.command, self.result),
                );
                let _ = LATEST.send(&tail(&self.stdout));
                let _ = ERRORS.send(&failure(code, cancelled, &self.stdout, &self.stderr));
                let _ = EXIT.send(&code);
                if std::mem::take(&mut self.pending) {
                    self.start()
                } else {
                    self.schedule()
                }
            } else if job.pipes_closed() {
                let _ = self.timer.send(Duration::from_millis(40));
            }
        }
        true
    }

    fn toggle_auto_run(&mut self) {
        if self.command.trim().is_empty() {
            return;
        }
        if self.editing {
            self.result = "Waiting".into();
            self.failed = false;
        }
        self.editing = false;
        self.auto_run = !self.auto_run;
        if !self.auto_run {
            self.pending = false;
        }
    }
}

// Test runners such as cargo test put the assertion on stdout and the
// failure notice on stderr. Reserve room for each in the prompt excerpt.
fn failure(code: i64, cancelled: bool, stdout: &str, stderr: &str) -> String {
    if cancelled || code == 0 {
        return String::new();
    }
    let mut report = format!("Exit {code}");
    let limit = if stdout.is_empty() || stderr.is_empty() {
        1450
    } else {
        720
    };
    for pipe in [stdout, stderr] {
        let text = tail(pipe);
        let text = text.trim();
        if !text.is_empty() {
            report.push('\n');
            report.push_str(&text[text.ceil_char_boundary(text.len().saturating_sub(limit))..]);
        }
    }
    report
}

impl Component for Runner {
    fn snapshot_config(&self) -> serde_json::Value {
        serde_json::json!({"command": self.command, "interval": PERIODS[self.saved_period.unwrap_or(self.period)]})
    }

    fn restore_config(&mut self, config: &serde_json::Value) {
        let Some(command) = config["command"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 2048 && !s.chars().any(char::is_control))
        else {
            return;
        };
        self.command = command.into();
        self.preset = PRESETS
            .iter()
            .position(|&s| s == command)
            .map_or(0, |i| (i + 1) % PRESETS.len());
        // Restoring never schedules a command. The first timer toggle selects
        // the saved interval, and Enter always runs just once.
        self.saved_period = PERIODS
            .iter()
            .position(|&s| s != 0 && config["interval"] == s);
        self.result = match self.saved_period {
            Some(i) => format!("Timer paused · t to resume every {}s", PERIODS[i]),
            None => "Ready · Enter to run".into(),
        };
        self.editing = false;
    }

    fn ports(&self) -> Ports {
        Ports::new()
            .input(ROOT)
            .input(CHANGED)
            .input(RUN)
            .output(STDOUT)
            .output(STDERR)
            .output(LATEST)
            .output(ERRORS)
            .output(EXIT)
    }

    fn message(&mut self, msg: &PortMessage) -> bool {
        if ROOT.read(msg).ok().flatten().is_some()
            && let Some(root) = directory()
            && self.root != root
        {
            self.stop_automation();
            let _ = workspace::set_title(&root.to_string_lossy());
            self.root = root;
            self.result = "Directory changed · confirm with Enter".into();
            return true;
        }
        if self.auto_run
            && (CHANGED.read(msg).ok().flatten().is_some()
                || RUN.read(msg).ok().flatten().is_some())
        {
            self.start();
            return true;
        }
        false
    }

    fn disconnected(&mut self, _: &str) -> bool {
        self.stop_automation();
        true
    }

    fn event(&mut self, event: Event) -> bool {
        if super::output::shortcut(&event, &["latest", "errors"]) {
            return true;
        }
        if let Event::Paste(ref text) = event
            && self.editing
        {
            let text = text.trim_end_matches(['\r', '\n']);
            if text.chars().any(char::is_control) || self.command.len() + text.len() > 2048 {
                self.result = "Paste one command, up to 2 KiB".into();
            } else {
                self.command.push_str(text);
            }
            return true;
        }
        if let Event::Mouse(mouse) = event {
            match mouse.kind {
                MouseEventKind::ScrollUp => self.scroll = self.scroll.saturating_add(3),
                MouseEventKind::ScrollDown => self.scroll = self.scroll.saturating_sub(3),
                _ => return false,
            }
            return true;
        }
        let Event::Key(key) = event else { return false };
        if key.kind == crossterm::event::KeyEventKind::Release {
            return false;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Up => self.scroll = self.scroll.saturating_add(1),
            KeyCode::Down => self.scroll = self.scroll.saturating_sub(1),
            _ if !self.editing && key.kind == crossterm::event::KeyEventKind::Repeat => {
                return false;
            }
            KeyCode::Esc | KeyCode::Char('c') if key.code == KeyCode::Esc || ctrl => {
                self.stop_automation();
                if let Some(job) = &mut self.job {
                    job.cancel();
                } else if !self.command.is_empty() {
                    self.editing = false
                }
            }
            KeyCode::Enter
                if self.job.is_none() && key.kind == crossterm::event::KeyEventKind::Press =>
            {
                self.start()
            }
            KeyCode::Char('a') if !self.editing || ctrl => self.toggle_auto_run(),
            KeyCode::Char('t') if !self.editing => {
                if let Some(period) = self.saved_period.take() {
                    self.period = period;
                    self.result.clear();
                } else {
                    self.period = (self.period + 1) % PERIODS.len();
                }
                if self.job.is_none() {
                    self.schedule()
                }
            }
            KeyCode::Char('h') if !self.editing => {
                self.scroll = 0;
                self.show_history = !self.show_history;
            }
            KeyCode::Char('e') if self.job.is_none() && !self.editing => {
                self.stop_automation();
                self.failed = false;
                self.result = "Edit command".into();
                self.editing = true
            }
            KeyCode::Tab if self.editing => {
                self.command = PRESETS[self.preset].into();
                self.preset = (self.preset + 1) % PRESETS.len();
            }
            KeyCode::Backspace if self.editing => {
                self.command.pop();
            }
            KeyCode::Char('u') if ctrl && self.editing => self.command.clear(),
            KeyCode::Char(c)
                if self.editing && !ctrl && self.command.len() + c.len_utf8() <= 2048 =>
            {
                self.command.push(c)
            }
            _ => return false,
        }
        true
    }

    fn render(&mut self, buf: &mut Buffer) {
        let area = buf.area;
        buf.set_style(area, Style::default().bg(PANEL).fg(TEXT));
        let [cmd, state, body, keys] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let line = Line::from(format!(
            " $ {}{}",
            self.command,
            if self.editing { "▏" } else { "" }
        ))
        .fg(BLUE)
        .bold();
        let scroll = if self.editing {
            line.width().saturating_sub(cmd.width.into()) as u16
        } else {
            0
        };
        Paragraph::new(line).scroll((0, scroll)).render(cmd, buf);
        let mut info = Vec::new();
        if self.auto_run {
            info.push(" Auto-run · on change/run ·".fg(GREEN))
        }
        if self.pending {
            info.push(" Queued".fg(BLUE))
        }
        if self.period != 0 {
            info.push(format!(" every {}s", PERIODS[self.period]).fg(BLUE))
        }
        info.push(format!(" {}", self.result).fg(if self.failed { Color::LightRed } else { TEXT }));
        Line::from(info).render(state, buf);
        let mut lines = Vec::new();
        if self.show_history {
            lines.extend(self.history.iter().map(|s| Line::from(s.as_str())));
        } else {
            for (name, text, color) in [
                ("stdout", &self.stdout, TEXT),
                ("stderr", &self.stderr, Color::LightRed),
            ] {
                if text.is_empty() {
                    continue;
                }
                lines.push(Line::from(name).fg(MUTED));
                lines.extend(
                    text.lines()
                        .map(|l| Line::from(l.replace(char::is_control, " ")).fg(color)),
                );
            }
        }
        let count = lines.len();
        let end = count.saturating_sub(body.height.into());
        self.scroll = self.scroll.min(end);
        let offset = if self.show_history {
            self.scroll
        } else {
            end - self.scroll
        };
        super::scrollbar(buf, body, count, body.height.into(), offset);
        Paragraph::new(lines).scroll((offset as u16, 0)).render(
            body.inner(Margin {
                horizontal: 1,
                vertical: 0,
            }),
            buf,
        );
        Line::from(if self.editing {
            " ↵ run   ctrl+a auto-run   tab presets   ctrl+u clear"
        } else {
            " ↵ run  a auto-run  t timer  h history  e edit  esc stop"
        })
        .fg(MUTED)
        .render(keys, buf);
    }
}
