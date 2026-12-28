//! A portable subset of a session. Tab layout is derived from the selection,
//! and every restore allocates fresh IDs before launching any children.
use super::{Layout, Multiplexer, PaneHost, PaneId, SavedPane, Tab};
use crate::{multiplexer::layout::PaneLayout, session::store::Placement};
use anyhow::{Context, Result, ensure};
use ratatui::layout::Rect;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize)]
struct Reference {
    pane: PaneId,
    target: String,
    generation: String,
    original: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Workflow {
    version: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    references: Vec<Reference>,
    panes: Vec<SavedPane>,
    placements: Vec<Placement>,
}

impl Workflow {
    pub(crate) fn placements(&self) -> &[Placement] {
        &self.placements
    }

    pub(crate) fn pane_ids(&self) -> impl Iterator<Item = PaneId> + '_ {
        self.placements.iter().map(|p| p.id)
    }

    pub(crate) fn capture(
        mux: &Multiplexer,
        mut placements: Vec<Placement>,
        apps: &FxHashMap<PaneId, PathBuf>,
    ) -> Result<Self> {
        let mut layout = mux.capture_layout(true).context("No panes to save")?;
        let ids = placements.iter().map(|p| p.id).collect::<FxHashSet<_>>();
        layout.panes.retain(|p| ids.contains(&p.id));
        ensure!(!layout.panes.is_empty(), "Drag across the center of a pane");
        layout.resolve();
        let kept = layout.panes.iter().map(|p| p.id).collect::<FxHashSet<_>>();
        placements.retain(|p| kept.contains(&p.id));
        for pane in &mut layout.panes {
            pane.pin_all = false;
            if let Some(component) = &mut pane.component {
                component.sources.retain(|id| kept.contains(id));
                // Only an explicit workflow save should persist drafts and commands.
                if let Some(config) = mux.pane(pane.id).and_then(|p| p.component_config()) {
                    component.config = config.clone();
                }
            } else if pane.resume.is_none()
                && let Some(exe) = apps.get(&pane.id)
            {
                // Never scrape a browser's arguments, URLs or environment.
                pane.resume = Some(vec![exe.to_string_lossy().into_owned()]);
            }
        }
        let workflow = Self {
            version: 1,
            references: layout
                .panes
                .iter()
                .filter_map(|p| {
                    let r = mux.pane(p.id)?.remote()?;
                    Some(Reference {
                        pane: p.id,
                        target: r.key.clone(),
                        generation: r.generation.clone(),
                        original: r.id,
                    })
                })
                .collect(),
            panes: layout.panes,
            placements,
        };
        workflow.validate()?;
        Ok(workflow)
    }

    fn tab(&self, number: usize) -> Result<Tab> {
        let centers = self
            .placements
            .iter()
            .map(|p| {
                (
                    p.id,
                    p.position.0 + f64::from(p.size.0) / 2.,
                    p.position.1 + f64::from(p.size.1) / 2.,
                )
            })
            .collect::<Vec<_>>();
        let mut tab = Tab::new(self.panes.first().context("empty snapshot")?.id, number);
        tab.layout = PaneLayout::from_positions(&centers).context("empty selection")?;
        Ok(tab)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(self.version == 1, "unsupported snapshot version");
        ensure!(
            (1..=64).contains(&self.panes.len()) && self.placements.len() == self.panes.len(),
            "select between 1 and 64 panes"
        );
        let mut seen = FxHashSet::default();
        for r in &self.references {
            ensure!(
                r.target.parse::<ratspace_client::Target>().is_ok()
                    && !r.generation.is_empty()
                    && r.generation.len() <= 255
                    && !r.generation.chars().any(char::is_control)
                    && self
                        .panes
                        .iter()
                        .any(|p| p.id == r.pane && p.component.is_none() && p.resume.is_none())
                    && seen.insert(r.pane),
                "invalid remote reference"
            );
        }
        let mut cells = 0u64;
        for placement in &self.placements {
            let (w, h) = placement.size;
            let (x, y) = placement.position;
            cells += u64::from(w) * u64::from(h);
            ensure!(
                x.abs() < 1e9
                    && y.abs() < 1e9
                    && (1..=4096).contains(&w)
                    && (1..=2048).contains(&h)
                    && cells <= 1_000_000,
                "invalid snapshot dimensions"
            );
        }
        for pane in &self.panes {
            ensure!(
                !pane.pin_all && pane.cwd.as_ref().is_none_or(|p| p.is_absolute()),
                "invalid snapshot pane"
            );
            if let Some(c) = &pane.component {
                ensure!(
                    !matches!(
                        c.name.as_str(),
                        "clipboard"
                            | "picker"
                            | "sessions"
                            | "snapshots"
                            | "remotes"
                            | "preview"
                            | "artifacts"
                    ),
                    "unsupported snapshot component"
                );
            }
        }
        Layout {
            active_tab: 0,
            tabs: vec![self.tab(1)?],
            panes: self.panes.clone(),
        }
        .validate()
    }

    pub(crate) fn restore(
        mut self,
        mux: &mut Multiplexer,
        host: &PaneHost,
        grid: (u16, u16),
        content: impl Fn(Rect) -> Rect,
    ) -> Result<Vec<Placement>> {
        self.validate()?;
        ensure!(self.panes.len() + mux.panes.len() <= 512, "too many panes");
        let number = mux.next_tab_number();
        let mut ids = FxHashMap::default();
        // A workflow never starts a network connection or duplicates a remote
        // process. A matching live projection can belong to several tabs.
        let mut referenced = FxHashSet::default();
        for r in &self.references {
            let (id, _) = mux
                .panes()
                .find(|(_, p)| {
                    p.remote().is_some_and(|remote| {
                        remote.key == r.target
                            && remote.generation == r.generation
                            && remote.id == r.original
                    })
                })
                .with_context(|| {
                    format!(
                        "Import {} with the original session before restoring",
                        r.target
                    )
                })?;
            ensure!(referenced.insert(id), "duplicate remote reference");
            ids.insert(r.pane, id);
        }
        for p in &self.panes {
            if ids.contains_key(&p.id) {
                continue;
            }
            ids.insert(p.id, mux.next_id);
            // Never reuse an ID even if a later launch fails.
            mux.next_id.0 += 1;
        }
        let mut labels = mux
            .panes
            .values()
            .filter_map(|p| p.label.clone())
            .collect::<FxHashSet<_>>();
        for pane in &mut self.panes {
            pane.id = ids[&pane.id];
            if let Some(c) = &mut pane.component {
                for id in &mut c.sources {
                    *id = ids[id];
                }
            }
            if let Some(label) = &mut pane.label
                && !labels.insert(label.clone())
            {
                let base = &label[..label.floor_char_boundary(86)];
                *label = (2..)
                    .map(|i| format!("{base}-{i}"))
                    .find(|s| labels.insert(s.clone()))
                    .unwrap();
            }
        }
        for place in &mut self.placements {
            place.id = ids[&place.id];
        }
        let mut tab = self.tab(number)?;
        if referenced.contains(&tab.id) {
            tab.id = mux.next_id;
            mux.next_id.0 += 1;
        }
        self.panes.retain(|p| !referenced.contains(&p.id));
        let layout = Layout {
            active_tab: 0,
            tabs: vec![tab],
            panes: self.panes,
        };
        let mut restored = layout.restore(host, grid, content)?;
        // Commit the new tab only after every process was successfully spawned.
        for pane in restored.panes.values_mut() {
            pane.explicit_tab = true;
        }
        mux.panes.append(&mut restored.panes);
        mux.open_tab(restored.tabs.remove(0), number);
        Ok(self.placements)
    }
}
