//! Check the on-disk graph before allocating panes or starting processes.
use super::{Builtin, Layout, Scope};
use anyhow::{Context, Result, ensure};
use rustc_hash::{FxHashMap, FxHashSet};

// IDs are stable, sparse counters. Leave headroom for new panes and one-based API IDs.
const MAX_ID: usize = usize::MAX / 2;

impl Layout {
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
                tab.id.0 <= MAX_ID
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
        let mut labels = FxHashSet::default();
        for pane in &self.panes {
            if let Some(label) = &pane.label {
                ensure!(
                    !label.is_empty()
                        && label.len() <= 96
                        && !label.starts_with("pane-")
                        && !label.chars().any(char::is_control)
                        && labels.insert(label),
                    "invalid or duplicate pane label"
                );
            }
            ensure!(
                pane.id.0 <= MAX_ID && (0.01..=16.).contains(&pane.font_scale),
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
                        && c.file.as_ref().is_none_or(|file| c.name == "preview"
                            && std::path::Path::new(file).is_absolute()
                            && !file.contains('\0'))
                        && (c.scope == Scope::Workspace || !c.sources.is_empty())
                        && c.sources.iter().collect::<FxHashSet<_>>().len() == c.sources.len()
                        && c.sources
                            .iter()
                            .all(|id| *id != pane.id && ids.contains(id)),
                    "invalid component or source"
                );
            }
        }
        self.validate_links()
    }

    fn validate_links(&self) -> Result<()> {
        // The live API rejects cycles. A corrupt file must not bypass that check.
        let mut inputs = FxHashMap::default();
        let mut consumers = FxHashMap::<_, Vec<_>>::default();
        let mut ready = Vec::new();
        for pane in &self.panes {
            let sources = pane
                .component
                .as_ref()
                .map_or(&[][..], |c| c.sources.as_slice());
            if sources.is_empty() {
                ready.push(pane.id);
            } else {
                inputs.insert(pane.id, sources.len());
            }
            for &id in sources {
                consumers.entry(id).or_default().push(pane.id);
            }
        }
        let mut visited = 0;
        while let Some(id) = ready.pop() {
            visited += 1;
            for next in consumers.get(&id).into_iter().flatten() {
                let left = inputs.get_mut(next).context("invalid component source")?;
                *left -= 1;
                if *left == 0 {
                    ready.push(*next);
                }
            }
        }
        ensure!(
            visited == self.panes.len(),
            "cycle in component connections"
        );
        Ok(())
    }
}
