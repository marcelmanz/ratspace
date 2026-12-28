//! Pick a session before opening a window or taking control of a VT.
use crate::session::{
    self, Info,
    picker::{Action, Entry, Mode, Picker, entries},
};
use anyhow::{Result, ensure};
use crossterm::{
    event::{self, DisableMouseCapture, EnableMouseCapture},
    execute,
};
use std::{
    io::{self, IsTerminal},
    path::Path,
    time::{Duration, Instant},
};

struct Restore;

impl Drop for Restore {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableMouseCapture);
        ratatui::restore();
    }
}

fn sessions(mode: Mode) -> Result<Vec<Entry>> {
    let saved = if mode == Mode::Attach {
        vec![]
    } else {
        session::store::saved()?
    };
    Ok(entries(session::list()?, saved))
}

pub(super) fn pick(
    mode: Mode,
    size: Option<crate::output::headless::VirtualSize>,
    socket: Option<&Path>,
) -> Result<Option<Info>> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "specify a session name outside an interactive terminal"
    );
    let initial = sessions(mode)?;
    ensure!(
        mode == Mode::Open || !initial.is_empty(),
        "no running sessions, start one with ratspace open NAME"
    );
    let current = initial.iter().find_map(|entry| match entry {
        Entry::Live(info) if Some(info.socket.as_path()) == socket => Some(info.name.clone()),
        _ => None,
    });
    let mut picker = Picker::load(mode, current, initial)?;
    let _restore = Restore;
    let mut terminal = ratatui::try_init()?;
    execute!(io::stdout(), EnableMouseCapture)?;
    let mut redraw = true;
    let refresh = Duration::from_secs(2);
    let mut next_list = Instant::now() + refresh;
    let mut next_star = picker
        .interval()
        .and_then(|interval| Instant::now().checked_add(interval));
    loop {
        if redraw {
            terminal.draw(|frame| picker.draw(frame.buffer_mut()))?;
            redraw = false;
        }
        let deadline = next_star.map_or(next_list, |time| time.min(next_list));
        if event::poll(deadline.saturating_duration_since(Instant::now()))? {
            match picker.event(event::read()?) {
                Action::Open(name) => return super::session::existing(&name).map(Some),
                Action::Create(name) => {
                    return session::Host {
                        name,
                        size,
                        create: true,
                        ..Default::default()
                    }
                    .launch()
                    .map(Some);
                }
                Action::Restore(name) => {
                    return session::Host {
                        name: Some(name),
                        size,
                        ..Default::default()
                    }
                    .launch()
                    .map(Some);
                }
                Action::Cancel => return Ok(None),
                Action::Redraw => redraw = true,
                Action::Ignore => {}
            }
        }
        let now = Instant::now();
        if now >= next_list {
            redraw |= picker.refresh(sessions(mode)?);
            next_list = now + refresh;
        }
        if next_star.is_some_and(|time| time <= now) {
            picker.animate();
            redraw = true;
            next_star = picker
                .interval()
                .and_then(|interval| now.checked_add(interval));
        }
    }
}
