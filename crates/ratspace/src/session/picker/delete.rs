//! A confirmation belongs to one specific host or saved file, never a row number.
use super::{Action, Entry, Info, Name, Picker};
use crate::session::store;
use anyhow::{Context, Result};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use ratspace_component::workspace::request;
use serde_json::json;
use std::{fs, os::unix::net::UnixStream};

pub(super) enum Deletion {
    Live(Info),
    Saved(Name, fs::Metadata),
}

impl Deletion {
    pub fn prepare(entry: &Entry) -> Result<Self> {
        match entry {
            Entry::Live(info) => Ok(Self::Live(info.clone())),
            Entry::Saved(name) => Ok(Self::Saved(name.clone(), store::identify(name)?)),
        }
    }

    pub fn matches(&self, entry: Option<&Entry>) -> bool {
        match (self, entry) {
            (Self::Live(old), Some(Entry::Live(now))) => {
                now.socket == old.socket && now.attached == old.attached
            }
            (Self::Saved(name, _), Some(Entry::Saved(now))) => name == now,
            _ => false,
        }
    }

    fn delete(self) -> Result<()> {
        match self {
            Self::Saved(name, file) => store::remove(&name, Some(&file)),
            Self::Live(info) => {
                // Each new host gets a fresh socket, even when reusing the name.
                request(
                    UnixStream::connect(&info.socket).context("Session unavailable, try again")?,
                    "session.delete",
                    &json!({"name": info.name, "attached": info.attached}),
                )?;
                Ok(())
            }
        }
    }
}

impl Picker {
    pub(super) fn confirm_delete(&mut self, event: Event) -> Action {
        let key = match event {
            Event::Resize(..) => return Action::Redraw,
            Event::Key(key) if key.kind == KeyEventKind::Press => key,
            _ => return Action::Ignore,
        };
        match key.code {
            KeyCode::Char('y' | 'Y')
                if self.confirmation_visible
                    && (key.modifiers - KeyModifiers::SHIFT).is_empty() =>
            {
                let delete = self.deleting.take().unwrap();
                match delete.delete() {
                    Ok(()) => {
                        self.sessions.remove(self.selected);
                        self.selected = self.selected.min(self.count().saturating_sub(1));
                    }
                    Err(e) => self.message = Some(e.to_string()),
                }
            }
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('n' | 'N') => self.deleting = None,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.deleting = None
            }
            _ => return Action::Ignore,
        }
        Action::Redraw
    }
}
