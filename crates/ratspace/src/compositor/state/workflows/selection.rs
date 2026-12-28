//! Super+S selects pane centers. Management lives in the Snapshots component.
use super::{State, Target};
use crate::{
    multiplexer::snapshot::Workflow,
    session::{Name, snapshots},
};
use anyhow::{Context, Result};
use crossterm::event::KeyCode;
use ratatui_smithay::RatatuiSmithay;
mod view;

type Point = (f64, f64);

pub(in crate::compositor::state) enum Selection {
    Select,
    Drag(Point, Point),
    Name(Box<Editor>),
}

pub(in crate::compositor::state) struct Editor {
    pub(in crate::compositor::state) workflow: Workflow,
    renderer: RatatuiSmithay,
    suggested: Name,
    expanding: bool,
    draft: String,
    cursor: usize,
    error: Option<String>,
}

impl Selection {
    pub(in crate::compositor::state) fn selecting(&self) -> bool {
        !matches!(self, Self::Name(_))
    }
}

impl Editor {
    fn edit(&mut self, key: KeyCode) {
        self.error = None;
        match key {
            KeyCode::Char(c)
                if self.draft.len() < 32 && (c.is_ascii_alphanumeric() || "-_.".contains(c)) =>
            {
                self.draft.insert(self.cursor, c);
                self.cursor += 1;
            }
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                self.draft.remove(self.cursor);
            }
            KeyCode::Delete if self.cursor < self.draft.len() => {
                self.draft.remove(self.cursor);
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(self.draft.len()),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.draft.len(),
            _ => {}
        }
    }

    fn name(&self) -> Result<Name> {
        if self.draft.is_empty() {
            Ok(self.suggested.clone())
        } else {
            self.draft.parse().map_err(anyhow::Error::msg)
        }
    }
}

impl State {
    pub(in crate::compositor::state) fn open_snapshots(&mut self) -> Result<()> {
        if self.terminal_grabbed()
            || self.space.drag.is_some()
            || !self.space.pointer_to_app.is_empty()
            || self.space.wire.is_some()
        {
            return Ok(());
        }
        self.finish_space_animations()?;
        if !self.space.visible {
            return Ok(());
        }
        self.shell_key_repeat = None;
        self.pane_repeat = None;
        self.space.pending_zoom = 0.;
        self.space.handle = None;
        self.space.last_blank_click = None;
        self.notice = None;
        self.space.snapshots = Some(Selection::Select);
        self.queue_terminal_redraw();
        Ok(())
    }

    pub(in crate::compositor::state) fn snapshot_key(&mut self, key: KeyCode) {
        if key == KeyCode::Esc {
            self.space.snapshots = None;
            self.queue_terminal_redraw();
            return;
        }
        let mut editor = match self.space.snapshots.take() {
            Some(Selection::Name(editor)) => editor,
            selection => {
                self.space.snapshots = selection;
                return;
            }
        };
        if key == KeyCode::Enter {
            match editor.name().and_then(|name| {
                self.save_workflow(
                    &name,
                    &editor.workflow,
                    editor.expanding && name == editor.suggested,
                )
            }) {
                Ok(()) => return,
                Err(error) => editor.error = Some(error.to_string()),
            }
        } else {
            editor.edit(key);
        }
        if let Err(error) = editor.draw(self.output_size) {
            eprintln!("ratspace: snapshot name: {error}");
        }
        self.space.snapshots = Some(Selection::Name(editor));
        self.request_redraw();
    }

    pub(in crate::compositor::state) fn snapshot_button(&mut self, point: Point, pressed: bool) {
        match self.space.snapshots {
            Some(Selection::Select) if pressed => {
                self.space.snapshots = Some(Selection::Drag(point, point));
                self.request_redraw();
            }
            Some(Selection::Drag(start, _)) if !pressed => {
                self.space.snapshots = Some(Selection::Select);
                if (start.0 - point.0).abs() >= 4. || (start.1 - point.1).abs() >= 4. {
                    match self.snapshot_editor(start, point) {
                        Ok(Some(editor)) => {
                            self.space.snapshots = Some(Selection::Name(Box::new(editor)))
                        }
                        Ok(None) => {}
                        Err(e) => eprintln!("ratspace: snapshot selection: {e:#}"),
                    }
                }
                self.queue_terminal_redraw();
            }
            _ => {}
        }
    }

    fn snapshot_editor(&mut self, start: Point, end: Point) -> Result<Option<Editor>> {
        let a = self.space_point(start);
        let b = self.space_point(end);
        let ids = self
            .space
            .items
            .iter()
            .filter_map(|item| {
                let Target::Terminal(id) = item.target else {
                    return None;
                };
                let x = item.x + f64::from(item.width) / 2.;
                let y = item.y + f64::from(item.height) / 2.;
                ((a.0.min(b.0)..=a.0.max(b.0)).contains(&x)
                    && (a.1.min(b.1)..=a.1.max(b.1)).contains(&y))
                .then_some(id)
            })
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return Ok(None);
        }
        let workflow = self.selected_workflow(&ids)?;
        let names = snapshots::list()?;
        self.space
            .frames
            .retain(|frame| names.contains(&frame.name));
        let expansion = self.space.expansion(&workflow);
        let expanding = expansion.is_some();
        let suggested = match expansion {
            Some(name) => name,
            None => snapshots::suggest(&names)?,
        };
        let (cols, rows) = self.terminal_size();
        if self
            .space
            .snapshot_bounds(workflow.pane_ids())
            .is_some_and(|b| {
                b.left < 0 || b.top < 0 || b.right >= i64::from(cols) || b.bottom >= i64::from(rows)
            })
        {
            self.frame_workflow(workflow.placements())?;
        }
        let mut editor = Editor {
            renderer: self
                .terminal_renderer
                .as_ref()
                .context("missing renderer")?
                .overlay_renderer()?,
            workflow,
            suggested,
            expanding,
            draft: String::new(),
            cursor: 0,
            error: None,
        };
        editor.draw(self.output_size)?;
        Ok(Some(editor))
    }

    pub(in crate::compositor::state) fn snapshot_motion(&mut self, point: Point) {
        if let Some(Selection::Drag(_, end)) = &mut self.space.snapshots {
            *end = point;
            self.request_redraw();
        }
    }
}
