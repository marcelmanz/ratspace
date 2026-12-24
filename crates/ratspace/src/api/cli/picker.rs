//! Pick a session before opening a window or taking control of a VT.
use crate::session::{self, Name};
use anyhow::{Result, ensure};
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute, queue,
    style::{Color, Print, ResetColor, SetForegroundColor},
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::io::{self, IsTerminal, Write};

struct Restore;
impl Drop for Restore {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), ResetColor, Show, LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

pub(super) fn pick(create: bool) -> Result<Option<Name>> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "specify a session name outside an interactive terminal"
    );
    let sessions = session::list()?;
    ensure!(
        create || !sessions.is_empty(),
        "no running sessions, start one with ratspace open NAME"
    );
    terminal::enable_raw_mode()?;
    let _restore = Restore;
    let mut out = io::stdout();
    execute!(out, EnterAlternateScreen, Hide)?;
    let mut selected: usize = 0;
    let mut name = String::new();
    loop {
        let (_, height) = terminal::size()?;
        let rows = usize::from(height.saturating_sub(6)).max(1);
        let start = (selected + 1).saturating_sub(rows);
        queue!(
            out,
            Clear(ClearType::All),
            MoveTo(2, 1),
            SetForegroundColor(Color::Yellow),
            Print("ratspace  /  sessions"),
            ResetColor
        )?;
        for (i, s) in sessions.iter().enumerate().skip(start).take(rows) {
            queue!(out, MoveTo(2, 3 + (i - start) as u16))?;
            if i == selected {
                queue!(out, SetForegroundColor(Color::Yellow), Print("> "))?;
            } else {
                queue!(out, Print("  "))?;
            }
            queue!(
                out,
                Print(format!(
                    "{}   {}×{}{}",
                    s.name,
                    s.width,
                    s.height,
                    if s.attached { "   (attached)" } else { "" }
                )),
                ResetColor
            )?;
        }
        if create && sessions.len() - start < rows {
            queue!(
                out,
                MoveTo(2, 3 + (sessions.len() - start) as u16),
                Print(if selected == sessions.len() {
                    "> "
                } else {
                    "  "
                }),
                Print("New session  "),
                Print(&name)
            )?;
        }
        queue!(
            out,
            MoveTo(2, height.saturating_sub(2)),
            Print("↑ ↓  Select    Enter  Open    Esc  Cancel")
        )?;
        out.flush()?;
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        match key.code {
            KeyCode::Esc => return Ok(None),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return Ok(None),
            KeyCode::Up => selected = selected.saturating_sub(1),
            KeyCode::Down => selected = (selected + 1).min(sessions.len() - usize::from(!create)),
            KeyCode::Enter if selected < sessions.len() => {
                return Ok(Some(sessions[selected].name.clone()));
            }
            KeyCode::Enter => {
                if let Ok(name) = name.parse() {
                    return Ok(Some(name));
                }
            }
            KeyCode::Backspace => {
                name.pop();
            }
            KeyCode::Char(c)
                if create
                    && name.len() < 32
                    && (c.is_ascii_alphanumeric() || (!name.is_empty() && "-_.".contains(c))) =>
            {
                selected = sessions.len();
                name.push(c);
            }
            _ => {}
        }
    }
}
