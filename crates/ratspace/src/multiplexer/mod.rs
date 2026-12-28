//! Manages shell panes, layout and keyboard navigation.
//!
//! Key bindings use key names such as `F2`, `Enter`, or `t`, prefixed by a configured leader modifier.

mod app_windows;
mod component;
mod host;
mod layout;
mod movement;
mod pane;
mod pinning;
pub(crate) use pinning::Membership;
pub(crate) mod snapshot;

use std::collections::BTreeMap;

use ratatui::layout::Rect;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Deserialize;

use self::layout::PaneLayout;
use crate::terminal::status::State as ProgramState;

pub(crate) use host::{OutputSender, PaneHost};
pub(crate) use layout::SplitAxis;
pub(crate) use movement::PaneMove;
pub(crate) use pane::{Destination, Pane};

/// Actions available to multiplexer key bindings.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub(crate) enum MultiplexerAction {
    ToggleComponent,
    /// Run a program without creating a terminal.
    Exec,
    Copy,
    Paste,
    /// Show the status bar while the binding is held.
    ShowBar,
    /// Disconnect from a named desktop.
    Detach,
    /// Switch between the multiplexer and the space overview.
    ToggleSpace,
    TogglePin,
    EditScrollback,
    ToggleViMode,
    Snapshots,
    /// Reset the space camera to the current pane.
    ResetView,
    /// Toggle the full space view.
    ToggleFullscreen,
    ResizeMode,
    ExitResize,
    ResizeLeft,
    ResizeRight,
    ResizeUp,
    ResizeDown,
    PanLeft,
    PanRight,
    PanUp,
    PanDown,
    MoveMode,
    ExitMove,
    MoveLeft,
    MoveRight,
    MoveUp,
    MoveDown,
    ZoomIn,
    ZoomOut,
    Tab1,
    Tab2,
    Tab3,
    Tab4,
    Tab5,
    Tab6,
    Tab7,
    Tab8,
    Tab9,
    MovePaneToTab1,
    MovePaneToTab2,
    MovePaneToTab3,
    MovePaneToTab4,
    MovePaneToTab5,
    MovePaneToTab6,
    MovePaneToTab7,
    MovePaneToTab8,
    MovePaneToTab9,
    /// Start a terminal in the current tab, splitting if occupied.
    SpawnTerminal,
    /// Split the active pane, inheriting its working directory.
    NewPane,
    /// Split the active pane with a shell in the home directory.
    NewPaneHome,
    /// Split the active pane side by side (new pane on the right), inheriting its directory.
    SplitRight,
    /// Split the active pane stacked (new pane below), inheriting its directory.
    SplitDown,
    /// Close the active pane and its applications.
    ClosePane,
    /// Close every pane in the active tab.
    CloseTab,
    /// Ask the focused graphical application to close its window.
    CloseWindow,
    /// Toggle focus between the active pane's app and its shell.
    ToggleTerminalFocus,
    /// Focus the next pane and its app, when available.
    FocusNextPane,
    /// Visit the next pane waiting for input or reporting a result.
    NextAttention,
    /// Return to the pane where attention navigation started.
    ReturnFromAttention,
    /// Focus the previous pane and its app, when available.
    FocusPreviousPane,
    /// Focus the pane to the left, right, above or below, across the layout's shared edges.
    FocusLeft,
    FocusRight,
    FocusUp,
    FocusDown,
    /// Increase the terminal font size.
    IncreaseFontSize,
    /// Decrease the terminal font size.
    DecreaseFontSize,
    /// Restore the configured terminal font size.
    ResetFontSize,
    /// Adjust text in a single pane without changing its layout or the Space camera.
    IncreasePaneFontSize,
    DecreasePaneFontSize,
    ResetPaneFontSize,
    /// Create a tab in the active pane's working directory.
    NewTab,
    /// Create a tab in the home directory.
    NewTabHome,
    /// Select the next multiplexer tab.
    NextTab,
    /// Select the previous multiplexer tab.
    PreviousTab,
    /// Cycle between BSP, master-stack, grid, and scrolling layouts.
    CycleLayout,
    /// Toggle the active pane between tiled and floating placement.
    ToggleFloatingPane,
    /// Fill the output with the focused pane, preserving the layout underneath.
    TogglePaneFullscreen,
    /// Run a command in a floating pane over the tab, or close it if it's open: the binding's
    /// `command`, in the active pane's directory. It closes when the command exits.
    ExecPopup,
}

impl MultiplexerAction {
    pub(crate) fn tab_number(self) -> Option<usize> {
        Some(match self {
            Self::Tab1 => 1,
            Self::Tab2 => 2,
            Self::Tab3 => 3,
            Self::Tab4 => 4,
            Self::Tab5 => 5,
            Self::Tab6 => 6,
            Self::Tab7 => 7,
            Self::Tab8 => 8,
            Self::Tab9 => 9,
            _ => return None,
        })
    }

    pub(crate) fn move_to_tab_number(self) -> Option<usize> {
        Some(match self {
            Self::MovePaneToTab1 => 1,
            Self::MovePaneToTab2 => 2,
            Self::MovePaneToTab3 => 3,
            Self::MovePaneToTab4 => 4,
            Self::MovePaneToTab5 => 5,
            Self::MovePaneToTab6 => 6,
            Self::MovePaneToTab7 => 7,
            Self::MovePaneToTab8 => 8,
            Self::MovePaneToTab9 => 9,
            _ => return None,
        })
    }
}

/// Identifies a pane independently of its position in the layout tree.
#[derive(
    Clone, Copy, Debug, Eq, Hash, Ord, PartialOrd, PartialEq, serde::Serialize, Deserialize,
)]
pub(crate) struct PaneId(usize);

impl PaneId {
    pub(crate) fn first() -> Self {
        Self(0)
    }

    pub(crate) fn number(self) -> u64 {
        self.0 as u64 + 1
    }

    pub(crate) fn external(self) -> String {
        format!("pane-{}", self.0 + 1)
    }

    pub(crate) fn from_external(number: u64) -> Option<Self> {
        Some(Self(usize::try_from(number).ok()?.checked_sub(1)?))
    }
}

/// Owns panes and assigns each one a terminal-cell area.
pub(crate) struct Multiplexer {
    /// Shell processes and terminal state indexed by stable pane ID.
    panes: BTreeMap<PaneId, Pane>,
    /// Never reuse an ID while a client may still refer to a closed pane.
    next_id: PaneId,
    /// Independent pane layout and focus state for each tab.
    tabs: Vec<Tab>,
    /// Tab receiving keyboard input and displayed on the output.
    active_tab: usize,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, Deserialize)]
pub(crate) enum LayoutMode {
    #[default]
    Bsp,
    MasterStack,
    Grid,
    Scrolling,
}

impl LayoutMode {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Bsp => "split",
            Self::MasterStack => "master-stack",
            Self::Grid => "grid",
            Self::Scrolling => "scrolling",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Bsp => "Split",
            Self::MasterStack => "Master stack",
            Self::Grid => "Grid",
            Self::Scrolling => "Scrolling",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Bsp => Self::MasterStack,
            Self::MasterStack => Self::Grid,
            Self::Grid => Self::Scrolling,
            Self::Scrolling => Self::Bsp,
        }
    }
}

pub(crate) struct TabInfo<'a> {
    pub index: usize,
    pub id: String,
    pub number: &'a str,
    pub panes: Vec<PaneId>,
    pub layout: LayoutMode,
    pub floating: &'a FxHashSet<PaneId>,
}

#[derive(Clone, serde::Serialize, Deserialize)]
struct Tab {
    // Reserved from the same counter as pane IDs, even for tabs created by a move.
    id: PaneId,
    name: String,
    layout: PaneLayout,
    resized_layout: Option<PaneLayout>,
    scrolling_width: f64,
    active_pane: PaneId,
    mode: LayoutMode,
    floating: FxHashSet<PaneId>,
    floating_positions: FxHashMap<PaneId, (u16, u16)>,
    floating_sizes: FxHashMap<PaneId, (u16, u16)>,
}

impl Multiplexer {
    /// Creates a multiplexer with one pane using the full available area.
    pub(crate) fn new(pane: Pane) -> Self {
        let first_pane = PaneId::first();
        Self {
            panes: BTreeMap::from([(first_pane, pane)]),
            next_id: PaneId(1),
            tabs: vec![Tab::new(first_pane, 1)],
            active_tab: 0,
        }
    }

    /// Returns the pane currently receiving keyboard input.
    pub(crate) fn active_pane(&self) -> Option<&Pane> {
        self.pane(self.active_pane_id())
    }

    /// Returns the active pane mutably.
    pub(crate) fn active_pane_mut(&mut self) -> Option<&mut Pane> {
        self.pane_mut(self.active_pane_id())
    }

    pub(crate) fn active_tab_empty(&self) -> bool {
        self.active_tab().layout.is_empty()
    }

    /// The reserved tab ID is never a live pane while the tab is empty.
    pub(crate) fn active_pane_id(&self) -> PaneId {
        self.active_tab().active_pane
    }

    /// Returns a pane by its stable identifier.
    pub(crate) fn pane(&self, id: PaneId) -> Option<&Pane> {
        self.panes.get(&id)
    }

    /// Store only the latest output and wake linked components without cloning their frames.
    pub(crate) fn publish(&mut self, id: PaneId, data: serde_json::Value) {
        let Some(source) = self.pane_mut(id) else {
            return;
        };
        source.output = data;
        for pane in self.panes.values_mut() {
            if pane.sources.contains(&id) {
                pane.invalidate();
            }
        }
    }

    /// Returns a pane mutably by its stable identifier.
    pub(crate) fn pane_mut(&mut self, id: PaneId) -> Option<&mut Pane> {
        self.panes.get_mut(&id)
    }

    /// Returns live panes with their stable identifiers in creation order.
    pub(crate) fn panes(&self) -> impl Iterator<Item = (PaneId, &Pane)> {
        self.panes.iter().map(|(&id, pane)| (id, pane))
    }

    pub(crate) fn into_panes(self) -> impl Iterator<Item = Pane> {
        self.panes.into_values()
    }

    pub(crate) fn panes_mut(&mut self) -> impl Iterator<Item = &mut Pane> {
        self.panes.values_mut()
    }

    pub(crate) fn pane_ids(&self) -> impl Iterator<Item = PaneId> + '_ {
        self.panes.keys().copied()
    }

    pub(crate) fn next_pane_id(&self) -> PaneId {
        self.next_id
    }

    fn insert_pane(&mut self, pane: Pane) {
        self.panes.insert(self.next_id, pane);
        self.next_id.0 += 1;
    }

    pub(crate) fn tab_info(&self) -> impl Iterator<Item = TabInfo<'_>> {
        self.tabs.iter().enumerate().map(|(index, tab)| TabInfo {
            index,
            id: format!("tab-{}", tab.id.0 + 1),
            number: &tab.name,
            panes: tab.layout.pane_ids(),
            layout: tab.mode,
            floating: &tab.floating,
        })
    }

    /// Returns every pane identifier with its terminal-cell rectangle.
    pub(crate) fn arrange(&self, area: Rect) -> Vec<(PaneId, Rect)> {
        self.active_tab().arrange(area)
    }

    pub(crate) fn tab_arrangements(
        &self,
        area: Rect,
    ) -> impl Iterator<Item = (usize, Vec<(PaneId, Rect)>)> + '_ {
        self.tabs
            .iter()
            .enumerate()
            .map(move |(i, tab)| (i, tab.arrange(area)))
    }

    /// Show each shared pane once, in its first tab in Space.
    pub(crate) fn space_tabs(&self, area: Rect) -> Vec<(usize, Vec<(PaneId, Rect)>)> {
        let mut seen = FxHashSet::default();
        self.tab_arrangements(area)
            .map(|(index, mut cells)| {
                cells.retain(|(id, _)| seen.insert(*id));
                (index, cells)
            })
            .collect()
    }

    /// Select a pane in any tab.
    pub(crate) fn select_pane_anywhere(&mut self, pane: PaneId) -> bool {
        let Some(index) = self.tab_for_pane(pane) else {
            return false;
        };
        if self.pane(pane).is_none() {
            return false;
        }
        self.select_tab(index);
        self.active_tab_mut().active_pane = pane;
        true
    }

    /// Apply space placement to pane ordering, moving a pane between tabs on a drop.
    pub(crate) fn reorder_space(
        &mut self,
        source: PaneId,
        destination: Option<PaneId>,
        positions: &[(PaneId, f64, f64)],
    ) {
        if let Some(target) = destination
            && !self.pinned(source)
            && !self.pinned(target)
        {
            self.move_beside(source, target, SplitAxis::LeftRight);
        }
        for tab in &mut self.tabs {
            if !tab.layout.contains(source) {
                continue;
            }
            let ids = tab.layout.pane_ids();
            let points: Vec<_> = positions
                .iter()
                .copied()
                .filter(|(id, _, _)| ids.contains(id))
                .collect();
            if points.len() == ids.len()
                && let Some(layout) = PaneLayout::from_positions(&points)
            {
                tab.layout = layout;
                tab.resized_layout = None;
                tab.mode = LayoutMode::Bsp;
            }
        }
    }

    /// Returns the visible pane IDs and names in tab order.
    pub(crate) fn tabs(&self) -> impl Iterator<Item = (usize, &str)> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| (index, tab.name.as_str()))
    }

    /// Tab labels in display order, with the most urgent pane status.
    pub(crate) fn tab_labels(&self) -> impl Iterator<Item = (&str, Option<ProgramState>)> {
        self.tabs.iter().map(|tab| {
            let mut priority = 0;
            let mut status = None;
            tab.layout.for_each_pane(|id| {
                if let Some(report) = self.pane(id).and_then(|p| p.statuses().indicator())
                    && report.priority() > priority
                {
                    priority = report.priority();
                    status = Some(report.state);
                }
            });
            (tab.name.as_str(), status)
        })
    }

    pub(crate) fn numbered_tab(&self, number: usize) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.name.parse() == Ok(number))
    }

    pub(crate) fn has_tab(&self, id: PaneId) -> bool {
        self.tabs.iter().any(|t| t.id == id)
    }

    pub(crate) fn active_tab_id(&self) -> PaneId {
        self.active_tab().id
    }

    pub(crate) fn active_tab_number(&self) -> usize {
        self.active_tab().name.parse().expect("numeric tab name")
    }

    pub(crate) fn active_tab_index(&self) -> usize {
        self.active_tab
    }

    pub(crate) fn tab_for_pane(&self, pane: PaneId) -> Option<usize> {
        if self.pane_is_visible(pane) {
            Some(self.active_tab)
        } else {
            self.tabs.iter().position(|tab| tab.layout.contains(pane))
        }
    }

    /// Returns whether a pane is part of the active tab.
    pub(crate) fn pane_is_visible(&self, pane: PaneId) -> bool {
        self.active_tab().layout.contains(pane)
    }

    /// Returns the selected layout strategy.
    pub(crate) fn layout_mode(&self) -> LayoutMode {
        self.active_tab().mode
    }

    pub(crate) fn floating_pane_ids(&self) -> impl Iterator<Item = PaneId> + '_ {
        self.active_tab().floating.iter().copied()
    }

    /// Cycles the active tab's layout strategy.
    pub(crate) fn cycle_layout(&mut self) {
        let tab = self.active_tab_mut();
        tab.mode = tab.mode.next();
        tab.resized_layout = None;
    }

    pub(crate) fn toggle_active_floating(&mut self) -> bool {
        let tab = self.active_tab_mut();
        if tab.layout.is_empty() {
            return false;
        }
        tab.resized_layout = None;
        let pane = tab.active_pane;
        if !tab.floating.insert(pane) {
            tab.floating.remove(&pane);
        }
        true
    }

    pub(crate) fn pane_is_floating(&self, pane: PaneId) -> bool {
        self.active_tab().floating.contains(&pane)
    }

    pub(crate) fn move_floating_pane(&mut self, pane: PaneId, x: u16, y: u16) -> bool {
        let Some(tab) = self
            .tabs
            .iter_mut()
            .find(|tab| tab.floating.contains(&pane))
        else {
            return false;
        };
        tab.floating_positions.insert(pane, (x, y));
        true
    }

    /// Reserve an identity for the tab without allocating a PTY or a pane.
    pub(crate) fn add_empty_tab(&mut self, number: usize) {
        let id = self.next_id;
        self.next_id.0 += 1;
        self.open_tab(Tab::empty(id, number), number);
    }

    pub(crate) fn next_tab_number(&self) -> usize {
        (1..)
            .find(|&n| {
                self.numbered_tab(n)
                    .is_none_or(|i| self.tabs[i].layout.is_empty())
            })
            .unwrap()
    }

    /// Creates a tab containing a newly allocated pane and selects it.
    pub(crate) fn add_tab(&mut self, pane: Pane) -> PaneId {
        self.add_named_tab(pane, self.next_tab_number())
    }

    pub(crate) fn add_named_tab(&mut self, pane: Pane, number: usize) -> PaneId {
        let pane_id = self.next_pane_id();
        self.insert_pane(pane);
        self.open_tab(Tab::new(pane_id, number), number);
        pane_id
    }

    /// An empty numbered tab is only reserved while the user is looking at it.
    /// Background moves and pinning use insert_tab directly to preserve focus.
    fn open_tab(&mut self, tab: Tab, number: usize) {
        if self.active_tab_empty() {
            self.tabs.remove(self.active_tab);
        }
        self.insert_tab(tab, number);
    }

    fn insert_tab(&mut self, mut tab: Tab, number: usize) {
        self.include_pinned(&mut tab);
        let position = self
            .tabs
            .iter()
            .position(|tab| tab.name.parse::<usize>().is_ok_and(|n| n > number))
            .unwrap_or(self.tabs.len());
        self.tabs.insert(position, tab);
        self.active_tab = position;
    }

    /// Selects the adjacent tab, wrapping around the tab list.
    pub(crate) fn switch_tab(&mut self, direction: isize) -> bool {
        if self.tabs.len() < 2 {
            return false;
        }
        let index = (self.active_tab as isize + direction).rem_euclid(self.tabs.len() as isize);
        self.select_tab(index as usize)
    }

    pub(crate) fn select_tab(&mut self, index: usize) -> bool {
        if index >= self.tabs.len() || index == self.active_tab {
            return false;
        }
        let previous = self.active_tab;
        self.active_tab = index;
        if self.tabs[previous].layout.is_empty() {
            self.tabs.remove(previous);
            if previous < index {
                self.active_tab -= 1;
            }
        }
        true
    }

    /// Swaps two pane positions within the active tab's layout.
    pub(crate) fn swap_panes(&mut self, first: PaneId, second: PaneId) -> bool {
        let tab = self.active_tab_mut();
        if let Some(layout) = &mut tab.resized_layout {
            layout.swap(first, second);
        }
        tab.layout.swap(first, second)
    }

    pub(crate) fn focus_pane(&mut self, pane: PaneId) -> bool {
        if !self.active_tab().layout.contains(pane) || self.pane(pane).is_none() {
            return false;
        }
        let changed = self.active_pane_id() != pane;
        self.active_tab_mut().active_pane = pane;
        changed
    }

    pub(crate) fn resize_pane(
        &mut self,
        pane: PaneId,
        axis: SplitAxis,
        edge: i8,
        delta: i16,
        area: Rect,
    ) -> bool {
        let tab = self.active_tab_mut();
        if tab.floating.contains(&pane) {
            let Some((_, current)) = tab.arrange(area).into_iter().find(|(id, _)| *id == pane)
            else {
                return false;
            };
            let mut next = current;
            match axis {
                SplitAxis::LeftRight => {
                    let max = if edge < 0 {
                        current
                            .x
                            .saturating_add(current.width)
                            .saturating_sub(area.x)
                    } else {
                        area.x.saturating_add(area.width).saturating_sub(current.x)
                    };
                    let width = (i32::from(current.width) + i32::from(delta) * i32::from(edge))
                        .clamp(i32::from(max.min(8)), i32::from(max))
                        as u16;
                    if edge < 0 {
                        next.x = current
                            .x
                            .saturating_add(current.width)
                            .saturating_sub(width);
                    }
                    next.width = width;
                }
                SplitAxis::TopBottom => {
                    let max = if edge < 0 {
                        current
                            .y
                            .saturating_add(current.height)
                            .saturating_sub(area.y)
                    } else {
                        area.y.saturating_add(area.height).saturating_sub(current.y)
                    };
                    let height = (i32::from(current.height) + i32::from(delta) * i32::from(edge))
                        .clamp(i32::from(max.min(4)), i32::from(max))
                        as u16;
                    if edge < 0 {
                        next.y = current
                            .y
                            .saturating_add(current.height)
                            .saturating_sub(height);
                    }
                    next.height = height;
                }
            }
            if current == next {
                return false;
            }
            tab.floating_positions.insert(pane, (next.x, next.y));
            tab.floating_sizes.insert(pane, (next.width, next.height));
            return true;
        }
        if !tab.layout.contains(pane) {
            return false;
        }
        if tab.mode == LayoutMode::Scrolling {
            if axis != SplitAxis::LeftRight || area.width < 2 {
                return false;
            }
            let current = (f64::from(area.width) * tab.scrolling_width) as i32;
            let next = (current + i32::from(delta) * i32::from(edge))
                .clamp(i32::from(area.width.min(8)), i32::from(area.width));
            if current == next {
                return false;
            }
            tab.scrolling_width = f64::from(next) / f64::from(area.width);
            return true;
        }
        if tab.mode != LayoutMode::Bsp && tab.resized_layout.is_none() {
            let rectangles: Vec<_> = tab
                .arrange(area)
                .into_iter()
                .filter(|(id, _)| !tab.floating.contains(id))
                .collect();
            let Some(mut layout) = PaneLayout::from_rectangles(&rectangles, area) else {
                return false;
            };
            if !layout.resize(pane, axis, edge, delta, area, &|id| {
                tab.floating.contains(&id)
            }) {
                return false;
            }
            tab.resized_layout = Some(layout);
            return true;
        }
        let layout = if tab.mode == LayoutMode::Bsp {
            &mut tab.layout
        } else if let Some(layout) = &mut tab.resized_layout {
            layout
        } else {
            return false;
        };
        layout.resize(pane, axis, edge, delta, area, &|id| {
            tab.floating.contains(&id)
        })
    }

    /// Keep a transient window in its parent's tab without resizing the
    /// browser or inserting a new tile into a manually resized layout.
    pub(crate) fn open_dialog(&mut self, parent: PaneId) -> Option<PaneId> {
        let id = self.next_pane_id();
        let index = self.tab_for_pane(parent)?;
        let tab = &mut self.tabs[index];
        if !tab.layout.split(parent, id, SplitAxis::LeftRight) {
            return None;
        }
        tab.floating.insert(id);
        tab.active_pane = id;
        self.insert_pane(Pane::window(parent, true));
        Some(id)
    }

    /// Add a focused pane floating over the active tab at `size` cells, centered, as a dialog
    /// is: the tiled layout (a manually resized one too) stays as it is.
    pub(crate) fn open_floating(&mut self, pane: Pane, size: (u16, u16)) -> Option<PaneId> {
        let id = self.next_pane_id();
        let tab = self.active_tab_mut();
        if tab.layout.is_empty() {
            tab.layout = PaneLayout::new(id);
        } else if !tab.layout.split(tab.active_pane, id, SplitAxis::LeftRight) {
            return None;
        }
        tab.floating.insert(id);
        tab.floating_sizes.insert(id, size);
        tab.active_pane = id;
        self.insert_pane(pane);
        Some(id)
    }

    /// Adds a pane along the selected axis and focuses it.
    pub(crate) fn split_active(&mut self, pane: Pane, axis: SplitAxis) -> Option<PaneId> {
        self.split_tab(self.active_tab, pane, axis)
    }

    pub(crate) fn split_tab(
        &mut self,
        index: usize,
        pane: Pane,
        axis: SplitAxis,
    ) -> Option<PaneId> {
        let new_id = self.next_pane_id();
        let tab = self.tabs.get_mut(index)?;
        if !tab.split(tab.active_pane, new_id, axis) {
            return None;
        }
        self.insert_pane(pane);
        Some(new_id)
    }

    /// Removes a closed pane from the layout and returns its shell state.
    pub(crate) fn remove_closed_pane(&mut self, id: PaneId) -> Option<(Pane, Option<PaneId>)> {
        if self.pane(id).is_none_or(Pane::is_open) {
            return None;
        }
        self.remove_pane(id)
    }

    /// Removes a pane, whether its shell has exited or is still running.
    pub(crate) fn remove_pane(&mut self, id: PaneId) -> Option<(Pane, Option<PaneId>)> {
        let preferred = self.tabs[self.tab_for_pane(id)?].id;
        for i in (0..self.tabs.len()).rev() {
            if self.tabs[i].id != preferred && self.tabs[i].layout.contains(id) {
                self.detach_pane(id, i);
            }
        }
        let tab_index = self.tab_for_pane(id)?;
        let replacement = self.detach_pane(id, tab_index);
        let pane = self.panes.remove(&id)?;
        for other in self.panes.values_mut() {
            if other.destination.is_some_and(|d| d.pane == id) {
                other.destination = None;
            }
        }
        if self.panes.is_empty() {
            // The empty-session splash starts a new desktop on Enter.
            self.tabs.truncate(1);
            self.active_tab = 0;
        }
        Some((pane, replacement))
    }

    /// Remove layout membership without closing the pane or its children.
    fn detach_pane(&mut self, id: PaneId, tab_index: usize) -> Option<PaneId> {
        self.tabs[tab_index].remove_from_layout(id);
        let was_active = tab_index == self.active_tab;
        let remaining = self.tabs[tab_index].layout.pane_ids();
        let replacement = self
            .pane(id)
            .and_then(Pane::source)
            .filter(|source| remaining.contains(source))
            .or_else(|| remaining.first().copied());
        if self.tabs[tab_index].active_pane == id
            && let Some(replacement) = replacement
        {
            self.tabs[tab_index].active_pane = replacement;
        }
        if replacement.is_none() && self.tabs.len() > 1 {
            self.tabs.remove(tab_index);
            if tab_index < self.active_tab {
                self.active_tab -= 1;
            } else if self.active_tab >= self.tabs.len() {
                self.active_tab = self.tabs.len() - 1;
            }
        }
        replacement.or_else(|| {
            (was_active && !self.active_tab().layout.is_empty()).then(|| self.active_pane_id())
        })
    }

    pub(crate) fn active_tab_pane_ids(&self) -> Vec<PaneId> {
        self.active_tab().layout.pane_ids()
    }

    /// Cycle in tab and split order, independent of pane IDs and Space stacking.
    pub(crate) fn adjacent_pane(
        &self,
        direction: isize,
        across_tabs: bool,
        skip: impl Fn(PaneId) -> bool,
    ) -> Option<PaneId> {
        let ids = if across_tabs {
            let mut ids = Vec::with_capacity(self.panes.len());
            let mut seen = FxHashSet::default();
            for (index, tab) in self.tabs.iter().enumerate() {
                // Start traversal at the empty tab's position in the cycle.
                if index == self.active_tab && tab.layout.is_empty() {
                    ids.push(tab.active_pane);
                }
                tab.layout.for_each_pane(|id| {
                    if seen.insert(id) {
                        ids.push(id)
                    }
                });
            }
            ids
        } else {
            self.active_tab_pane_ids()
        };
        let active = self.active_pane_id();
        let start = ids.iter().position(|id| *id == active)? as isize;
        let count = ids.len() as isize;
        (1..=count)
            .map(|step| ids[(start + step * direction).rem_euclid(count) as usize])
            .find(|&id| self.pane(id).is_some_and(Pane::is_open) && !skip(id))
    }

    /// Returns whether every pane's shell has exited.
    pub(crate) fn all_panes_closed(&self) -> bool {
        self.panes.values().all(|pane| !pane.is_open())
    }

    fn active_tab(&self) -> &Tab {
        &self.tabs[self.active_tab]
    }

    fn active_tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active_tab]
    }
}

impl Tab {
    fn new(id: PaneId, number: usize) -> Self {
        Self {
            layout: PaneLayout::new(id),
            ..Self::empty(id, number)
        }
    }

    fn empty(id: PaneId, number: usize) -> Self {
        Self {
            id,
            name: number.to_string(),
            layout: PaneLayout::default(),
            resized_layout: None,
            scrolling_width: 2.0 / 3.0,
            active_pane: id,
            mode: LayoutMode::Bsp,
            floating: FxHashSet::default(),
            floating_positions: FxHashMap::default(),
            floating_sizes: FxHashMap::default(),
        }
    }

    fn remove_from_layout(&mut self, id: PaneId) -> bool {
        if !self.layout.remove(id) {
            return false;
        }
        if let Some(layout) = &mut self.resized_layout
            && layout.remove(id)
            && layout.is_empty()
        {
            self.resized_layout = None;
        }
        self.floating.remove(&id);
        self.floating_positions.remove(&id);
        self.floating_sizes.remove(&id);
        true
    }

    fn split(&mut self, target: PaneId, new_id: PaneId, axis: SplitAxis) -> bool {
        if self.layout.is_empty() {
            self.layout = PaneLayout::new(new_id);
        } else if !self.layout.split(target, new_id, axis) {
            return false;
        }
        if let Some(layout) = &mut self.resized_layout
            && !layout.split(target, new_id, axis)
        {
            // A floating pane is absent from the resized tiled layout.
            // Rebuild from the primary layout so its new sibling is visible.
            self.resized_layout = None;
        }
        self.active_pane = new_id;
        true
    }

    fn arrange(&self, area: Rect) -> Vec<(PaneId, Rect)> {
        let ids = self.layout.pane_ids();
        let tiled: Vec<_> = ids
            .iter()
            .copied()
            .filter(|id| !self.floating.contains(id))
            .collect();
        let mut panes = if let Some(layout) = &self.resized_layout {
            layout.arrange_excluding(area, |id| self.floating.contains(&id))
        } else {
            match self.mode {
                LayoutMode::Bsp => self
                    .layout
                    .arrange_excluding(area, |id| self.floating.contains(&id)),
                LayoutMode::Grid => arrange_grid(&tiled, area),
                LayoutMode::MasterStack => arrange_master_stack(&tiled, area),
                LayoutMode::Scrolling => {
                    // A focused dialog follows its parent in layout order.
                    // Keep the strip anchored there while the dialog is open.
                    let active = ids
                        .iter()
                        .rev()
                        .skip_while(|&&id| id != self.active_pane)
                        .find(|id| !self.floating.contains(id))
                        .copied()
                        .unwrap_or(self.active_pane);
                    arrange_scrolling(&tiled, area, active, self.scrolling_width)
                }
            }
        };

        let mut floating: Vec<_> = ids
            .into_iter()
            .filter(|id| self.floating.contains(id))
            .collect();
        floating.sort_by_key(|id| *id == self.active_pane);
        for (index, id) in floating.into_iter().enumerate() {
            let (float_width, float_height) = self.floating_sizes.get(&id).copied().unwrap_or((
                (area.width.saturating_mul(3) / 4).max(1),
                (area.height.saturating_mul(3) / 4).max(1),
            ));
            let float_width = float_width.min(area.width).max(1);
            let float_height = float_height.min(area.height).max(1);
            let step = index as u16 * 2;
            let default_x = area
                .x
                .saturating_add((area.width.saturating_sub(float_width)) / 2)
                .saturating_add(step)
                .min(
                    area.x
                        .saturating_add(area.width.saturating_sub(float_width)),
                );
            let default_y = area
                .y
                .saturating_add((area.height.saturating_sub(float_height)) / 2)
                .saturating_add(step)
                .min(
                    area.y
                        .saturating_add(area.height.saturating_sub(float_height)),
                );
            let (x, y) = self
                .floating_positions
                .get(&id)
                .copied()
                .unwrap_or((default_x, default_y));
            let x = x.clamp(
                area.x,
                area.x
                    .saturating_add(area.width.saturating_sub(float_width)),
            );
            let y = y.clamp(
                area.y,
                area.y
                    .saturating_add(area.height.saturating_sub(float_height)),
            );
            panes.push((id, Rect::new(x, y, float_width, float_height)));
        }
        panes
    }
}

fn arrange_scrolling(
    ids: &[PaneId],
    area: Rect,
    active: PaneId,
    width_ratio: f64,
) -> Vec<(PaneId, Rect)> {
    if ids.is_empty() {
        return Vec::new();
    }
    if ids.len() == 1 {
        return vec![(ids[0], area)];
    }
    let start = ids.iter().position(|id| *id == active).unwrap_or(0);
    let width = ((f64::from(area.width) * width_ratio) as u16).max(1);
    ids.iter()
        .cycle()
        .skip(start)
        .take(ids.len())
        .enumerate()
        .map(|(index, id)| {
            let x = area.x.saturating_add((index as u16).saturating_mul(width));
            (*id, Rect::new(x, area.y, width, area.height))
        })
        .collect()
}

fn arrange_grid(ids: &[PaneId], area: Rect) -> Vec<(PaneId, Rect)> {
    if ids.is_empty() {
        return Vec::new();
    }
    let cols = (ids.len() as f64).sqrt().ceil() as u16;
    let rows = ids.len().div_ceil(usize::from(cols)) as u16;
    ids.iter()
        .enumerate()
        .map(|(index, id)| {
            let col = index as u16 % cols;
            let row = index as u16 / cols;
            let row_cols =
                (ids.len() - usize::from(row) * usize::from(cols)).min(usize::from(cols)) as u16;
            let x0 = u32::from(area.width) * u32::from(col) / u32::from(row_cols);
            let x1 = u32::from(area.width) * u32::from(col + 1) / u32::from(row_cols);
            let y0 = u32::from(area.height) * u32::from(row) / u32::from(rows);
            let y1 = u32::from(area.height) * u32::from((row + 1).min(rows)) / u32::from(rows);
            (
                *id,
                Rect::new(
                    area.x + x0 as u16,
                    area.y + y0 as u16,
                    (x1 - x0) as u16,
                    (y1 - y0) as u16,
                ),
            )
        })
        .collect()
}

fn arrange_master_stack(ids: &[PaneId], area: Rect) -> Vec<(PaneId, Rect)> {
    if ids.len() < 2 {
        return arrange_grid(ids, area);
    }
    let (master, rest) = SplitAxis::LeftRight.divide(area);
    let mut panes = vec![(ids[0], master)];
    let stack_area = Rect::new(rest.x, rest.y, rest.width, rest.height);
    for (index, id) in ids[1..].iter().enumerate() {
        let y0 = u32::from(stack_area.height) * index as u32 / (ids.len() - 1) as u32;
        let y1 = u32::from(stack_area.height) * (index as u32 + 1) / (ids.len() - 1) as u32;
        panes.push((
            *id,
            Rect::new(
                stack_area.x,
                stack_area.y + y0 as u16,
                stack_area.width,
                (y1 - y0) as u16,
            ),
        ));
    }
    panes
}

impl Multiplexer {
    /// Apply a host layout only while the whole tab still belongs to it.
    /// A locally rearranged mixed tab always keeps its own layout.
    pub(crate) fn project_layout(
        &mut self,
        index: usize,
        name: &str,
        cells: &[(PaneId, ratspace_client::model::Area, bool)],
    ) -> bool {
        let Some(tab) = self.tabs.get_mut(index) else {
            return false;
        };
        let ids = tab.layout.pane_ids();
        if ids.len() != cells.len() || !ids.iter().all(|id| cells.iter().any(|(i, _, _)| i == id)) {
            return false;
        }
        tab.mode = match name {
            "grid" => LayoutMode::Grid,
            "master-stack" => LayoutMode::MasterStack,
            "scrolling" => LayoutMode::Scrolling,
            _ => LayoutMode::Bsp,
        };
        tab.floating.clear();
        let mut tiles = vec![];
        let mut bounds = Rect::default();
        for &(id, r, float) in cells {
            if float {
                tab.floating.insert(id);
                continue;
            }
            let rect = Rect::new(
                r.x.clamp(0, 65535) as u16,
                r.y.clamp(0, 65535) as u16,
                r.width,
                r.height,
            );
            if rect.is_empty() {
                continue;
            }
            bounds = bounds.union(rect);
            tiles.push((id, rect));
        }
        tab.resized_layout = if tab.mode != LayoutMode::Scrolling
            && tiles.len() + tab.floating.len() == ids.len()
            && tiles.len() <= 128
        {
            PaneLayout::from_rectangles(&tiles, bounds)
        } else {
            None
        };
        true
    }
}

#[cfg(test)]
mod floating_tests {
    use super::*;

    #[test]
    fn a_floating_pane_opens_over_the_tiles_without_moving_them() {
        let area = Rect::new(0, 0, 120, 40);
        let mut tab = Tab::new(PaneId(0), 1);
        assert!(tab.layout.split(PaneId(0), PaneId(1), SplitAxis::LeftRight));
        let mut mux = Multiplexer {
            panes: Default::default(),
            next_id: PaneId(2),
            tabs: vec![tab],
            active_tab: 0,
        };
        let tiles = mux.arrange(area);
        let id = mux
            .open_floating(Pane::window(PaneId(0), false), (96, 32))
            .unwrap();
        assert_eq!(id, PaneId(2));
        assert_eq!(mux.active_pane_id(), id);
        assert!(mux.pane_is_floating(id));
        let arranged = mux.arrange(area);
        assert_eq!(&arranged[..2], &tiles[..]);
        assert_eq!(arranged[2], (id, Rect::new(12, 4, 96, 32)));
    }

    #[test]
    fn a_floating_pane_can_open_on_an_empty_tab() {
        let mut mux = Multiplexer {
            panes: Default::default(),
            next_id: PaneId(1),
            tabs: vec![Tab::empty(PaneId(0), 1)],
            active_tab: 0,
        };
        let id = mux
            .open_floating(Pane::window(PaneId(0), false), (60, 20))
            .unwrap();
        assert_eq!(
            mux.arrange(Rect::new(0, 0, 120, 40)),
            [(id, Rect::new(30, 10, 60, 20))]
        );
    }
}

#[cfg(test)]
mod split_tests {
    use super::*;

    #[test]
    fn a_chosen_axis_wins_over_the_longer_side() {
        // A wide pane would split side by side; asked for TopBottom, it stacks.
        let area = Rect::new(0, 0, 120, 40);
        let mut tab = Tab::new(PaneId(0), 1);
        assert!(tab.split(PaneId(0), PaneId(1), SplitAxis::TopBottom));
        assert_eq!(
            tab.arrange(area),
            [
                (PaneId(0), Rect::new(0, 0, 120, 20)),
                (PaneId(1), Rect::new(0, 20, 120, 20))
            ]
        );
        assert_eq!(tab.active_pane, PaneId(1));
        // And a tall one goes side by side when asked.
        assert!(tab.split(PaneId(1), PaneId(2), SplitAxis::LeftRight));
        let right = tab.arrange(area)[2].1;
        assert_eq!((right.x, right.y, right.height), (60, 20, 20));
    }
}
