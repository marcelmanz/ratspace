//! Durable layout and launch data. Live PTYs, buffers and process IDs never go on disk.
use std::{fs, path::PathBuf};

use anyhow::{Context, Result, ensure};
use ratspace_component::workspace::Scope;
use rustc_hash::FxHashSet;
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
            if matches!(pane.component_name(), Some("picker" | "sessions")) {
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
                cwd: None,
                label: pane.label.clone(),
                font_scale: pane.font_scale,
                resume: pane.resume.clone(),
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
            }
            pane.cwd = pane.foreground.into_iter().chain(pane.pid).find_map(|pid| {
                fs::read_link(format!("/proc/{pid}/cwd"))
                    .ok()
                    .filter(|p| p.is_absolute() && p.to_str().is_some() && p.is_dir())
            });
        }
    }

    /// Check all references and allocation bounds before launching any children.
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.active_tab < self.tabs.len() && (1..=512).contains(&self.panes.len()),
            "invalid desktop size"
        );
        let ids = self.panes.iter().map(|p| p.id).collect::<FxHashSet<_>>();
        let mut seen = FxHashSet::default();
        let mut tabs = FxHashSet::default();
        let mut numbers = FxHashSet::default();
        for tab in &self.tabs {
            ensure!(
                tab.id.0 < 65536
                    && tabs.insert(tab.id)
                    && tab.name.parse::<usize>().is_ok_and(|n| n > 0)
                    && numbers.insert(&tab.name),
                "invalid tab"
            );
            let members = tab.layout.pane_ids();
            ensure!(
                tab.layout.valid_ratios()
                    && (0.0..=1.0).contains(&tab.scrolling_width)
                    && members.contains(&tab.active_pane)
                    && members
                        .iter()
                        .all(|id| ids.contains(id) && seen.insert(*id))
                    && tab.floating.iter().all(|id| members.contains(id)),
                "invalid tab layout"
            );
            if let Some(layout) = &tab.resized_layout {
                let resized = layout.pane_ids();
                let unique = resized.iter().collect::<FxHashSet<_>>();
                ensure!(
                    layout.valid_ratios()
                        && resized.len() == unique.len()
                        && resized.iter().all(|id| members.contains(id))
                        && members
                            .iter()
                            .all(|id| tab.floating.contains(id) || unique.contains(id)),
                    "invalid resized layout"
                );
            }
        }
        ensure!(
            seen.len() == self.panes.len(),
            "unassigned or duplicate pane"
        );
        for pane in &self.panes {
            ensure!(
                pane.id.0 < 65536 && (0.01..=16.).contains(&pane.font_scale),
                "invalid pane"
            );
            if let Some(args) = &pane.resume {
                ensure!(
                    pane.component.is_none()
                        && args.first().is_some_and(|s| !s.is_empty())
                        && args.iter().all(|arg| !arg.contains('\0'))
                        && args.iter().map(|arg| arg.len() + 1).sum::<usize>() <= 65536,
                    "invalid saved command"
                );
            }
            if let Some(c) = &pane.component {
                ensure!(
                    (Builtin::recognizes(&c.name)
                        || (std::path::Path::new(&c.name).is_absolute()
                            && !c.name.chars().any(char::is_control)))
                        && (c.scope == Scope::Workspace || !c.sources.is_empty())
                        && c.sources
                            .iter()
                            .all(|id| *id != pane.id && ids.contains(id)),
                    "invalid component or source"
                );
            }
        }
        Ok(())
    }

    pub(crate) fn restore(self, host: &PaneHost, (cols, rows): (u16, u16)) -> Result<Multiplexer> {
        let last = self
            .panes
            .iter()
            .map(|p| p.id.0)
            .chain(self.tabs.iter().map(|t| t.id.0))
            .max()
            .context("missing panes")?;
        let mut panes = Vec::new();
        panes.resize_with(last + 1, || None);
        for saved in self.panes {
            let id = saved.id;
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
            panes[id.0] = Some(pane);
        }
        Ok(Multiplexer {
            panes,
            tabs: self.tabs,
            active_tab: self.active_tab,
        })
    }
}
