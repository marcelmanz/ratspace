//! Durable layout and launch data. Live PTYs, buffers and process IDs never go on disk.
mod validate;

use std::{collections::BTreeMap, fs, path::PathBuf};

use anyhow::{Context, Result};
use ratatui::layout::Rect;
use ratspace_component::workspace::Scope;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use super::{Multiplexer, Pane, PaneHost, PaneId, Tab};
use crate::{
    components::{Builtin, Launch},
    terminal::pty::CommandSpec,
};

#[derive(Serialize, Deserialize)]
pub(crate) struct Layout {
    tabs: Vec<Tab>,
    active_tab: usize,
    panes: Vec<SavedPane>,
}

#[derive(Serialize, Deserialize)]
struct SavedPane {
    id: PaneId,
    cwd: Option<PathBuf>,
    font_scale: f32,
    label: Option<String>,
    component: Option<SavedComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resume: Option<Vec<String>>,
    // Resolve process metadata on the writer thread, away from input and rendering.
    #[serde(skip)]
    pid: Option<u32>,
    #[serde(skip)]
    foreground: Option<u32>,
}

#[derive(Serialize, Deserialize)]
struct SavedComponent {
    name: String,
    scope: Scope,
    sources: Vec<PaneId>,
    file: Option<String>,
}

impl Multiplexer {
    pub(crate) fn save_layout(&self) -> Option<Layout> {
        let mut tabs = self.tabs.clone();
        let mut active_tab = self.active_tab;
        let mut panes = Vec::new();
        for (id, pane) in self.panes() {
            if pane.is_dialog() || matches!(pane.component_name(), Some("picker" | "sessions")) {
                for tab in &mut tabs {
                    if tab.layout.remove(id) {
                        tab.resized_layout = None;
                        tab.floating.remove(&id);
                        tab.floating_positions.remove(&id);
                        tab.floating_sizes.remove(&id);
                        if tab.active_pane == id
                            && let Some(next) = pane
                                .source()
                                .filter(|&p| tab.layout.contains(p))
                                .or_else(|| tab.layout.pane_ids().first().copied())
                        {
                            tab.active_pane = next;
                        }
                    }
                }
                continue;
            }
            let component = pane.component_name().map(|name| SavedComponent {
                name: name.to_owned(),
                scope: pane.scope().unwrap_or_default(),
                sources: pane.sources.clone(),
                file: pane.preview_file(),
            });
            panes.push(SavedPane {
                id,
                cwd: pane.resume.as_ref().map(|r| r.cwd.clone()),
                label: pane.label.clone(),
                font_scale: pane.font_scale,
                resume: pane.resume.as_ref().map(|r| r.argv.clone()),
                pid: pane.process_id(),
                foreground: pane.foreground_pid(),
                component,
            });
        }
        if panes.is_empty() {
            return None;
        }
        for i in (0..tabs.len()).rev() {
            if tabs[i].layout.pane_ids().is_empty() {
                tabs.remove(i);
                if i < active_tab {
                    active_tab -= 1;
                }
            }
        }
        active_tab = active_tab.min(tabs.len() - 1);
        let ids = panes.iter().map(|p| p.id).collect::<FxHashSet<_>>();
        for pane in &mut panes {
            if let Some(component) = &mut pane.component {
                component.sources.retain(|id| ids.contains(id));
                if component.sources.is_empty() && component.scope == Scope::Pane {
                    pane.component = None;
                }
            }
        }
        Some(Layout {
            tabs,
            active_tab,
            panes,
        })
    }
}

impl Layout {
    pub(crate) fn resolve(&mut self) {
        for pane in &mut self.panes {
            if pane.component.is_none()
                && let Some(pid) = pane.foreground.or(pane.pid)
                && let Some(args) = crate::agent::resume(pid)
            {
                pane.resume = Some(args);
                // An agent resume uses the project it is running in.
                pane.cwd = None;
            }
            if pane.cwd.is_some() {
                continue;
            }
            pane.cwd = pane.foreground.into_iter().chain(pane.pid).find_map(|pid| {
                fs::read_link(format!("/proc/{pid}/cwd"))
                    .ok()
                    .filter(|p| p.is_absolute() && p.to_str().is_some() && p.is_dir())
            });
        }
    }

    pub(crate) fn restore(
        self,
        host: &PaneHost,
        (cols, rows): (u16, u16),
        content: impl Fn(Rect) -> Rect,
    ) -> Result<Multiplexer> {
        // Only the active tab gets a regular resize pass. Initialize the
        // others at their actual split sizes before their first frame.
        let area = Rect::new(0, 0, cols, rows);
        let areas: FxHashMap<_, _> = self.tabs.iter().flat_map(|tab| tab.arrange(area)).collect();
        let last = self
            .panes
            .iter()
            .map(|p| p.id.0)
            .chain(self.tabs.iter().map(|t| t.id.0))
            .max()
            .context("missing panes")?;
        let mut panes = BTreeMap::new();
        for saved in self.panes {
            let id = saved.id;
            let area = content(*areas.get(&id).context("missing saved pane area")?);
            let (cols, rows) = super::pane::grid_size(area.width, area.height, saved.font_scale);
            let cwd = saved.cwd.filter(|p| p.is_absolute() && p.is_dir());
            // Never rerun a command from a fallback directory.
            let resume = saved.resume.filter(|_| cwd.is_some());
            let cwd = cwd
                .or_else(|| dirs::home_dir().filter(|p| p.is_dir()))
                .unwrap_or_else(|| PathBuf::from("/"));
            let mut pane = if let Some(c) = saved.component {
                let launch = Launch {
                    name: &c.name,
                    confirm: !Builtin::recognizes(&c.name),
                    scope: c.scope,
                    file: c.file.as_deref(),
                };
                let mut pane = Pane::component(launch, &cwd, host, id, c.sources.first().copied())?;
                pane.sources = c.sources;
                pane.resize(cols, rows)?;
                pane
            } else {
                let spec = CommandSpec {
                    confirm: resume.is_some(),
                    resume: resume.is_some(),
                    argv: resume.unwrap_or_default(),
                    cwd,
                    label: saved.label,
                };
                Pane::spawn(cols, rows, host, id, Some(&spec))?
            };
            pane.font_scale = saved.font_scale;
            panes.insert(id, pane);
        }
        Ok(Multiplexer {
            panes,
            next_id: PaneId(last + 1),
            tabs: self.tabs,
            active_tab: self.active_tab,
        })
    }
}
