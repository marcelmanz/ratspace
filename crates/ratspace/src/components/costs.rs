//! Combine explicitly reported session totals with estimates from local agent usage.
use crate::agent as discover;
mod usage;

use super::{
    monitor::{BLUE, GREEN, MUTED, PANEL, Row, Snapshot},
    processes,
};
use ratspace_component::prelude::*;
use rustc_hash::FxHashMap;
use serde_json::json;
use std::path::PathBuf;
use tui_piechart::{PieChart, PieSlice};

const PALETTE: [Color; 5] = [
    BLUE,
    GREEN,
    Color::Rgb(243, 192, 109),
    Color::Rgb(189, 164, 231),
    Color::Rgb(228, 147, 152),
];

fn usd(n: u64) -> String {
    let mut amount = format!("${}.{:06}", n / 1_000_000, n % 1_000_000);
    while amount.ends_with('0') && amount.len() - amount.find('.').unwrap() > 3 {
        amount.pop();
    }
    amount
}

#[derive(Default)]
pub(super) struct Tracker {
    pub empty: &'static str,
    logs: FxHashMap<PathBuf, Tracked>,
    slices: Vec<f64>,
    total: String,
    metric: &'static str,
}

struct Tracked {
    pane: String,
    agent: discover::Agent,
    log: usage::Log,
    live: bool,
}

struct Session {
    pane: String,
    name: String,
    model: String,
    micros: Option<u64>,
    estimated: bool,
    input: u64,
    output: u64,
}

impl Tracker {
    pub fn rows(&mut self, snapshot: &Snapshot, scope: Scope) -> anyhow::Result<Vec<Row>> {
        let included =
            |pane: &str| scope == Scope::Workspace || snapshot.panes.iter().any(|p| p.id == pane);
        let ledger = workspace::call("cost.list", &json!({}))?;
        let mut sessions = Vec::new();
        for s in ledger["sessions"].as_array().into_iter().flatten() {
            let pane = s["pane"].as_str().unwrap_or_default();
            if included(pane) {
                sessions.push(Session {
                    pane: pane.into(),
                    name: s["session"].as_str().unwrap_or_default().into(),
                    model: s["model"].as_str().unwrap_or(pane).into(),
                    micros: s["usd_micros"].as_u64(),
                    estimated: false,
                    input: s["input_tokens"].as_u64().unwrap_or_default(),
                    output: s["output_tokens"].as_u64().unwrap_or_default(),
                });
            }
        }
        // Keep completed sessions visible while this component stays open.
        self.empty = "Run Codex or Claude Code to track usage";
        let mut active = Vec::new();
        for (pid, owner) in processes::tree(processes::roots(snapshot, scope)) {
            if let Some(session) = discover::find(pid) {
                let path = match session.path {
                    Ok(path) => path,
                    Err(message) => {
                        self.empty = message;
                        continue;
                    }
                };
                self.empty = "Session found. Waiting for token usage.";
                active.push(path.clone());
                let t = self.logs.entry(path).or_insert_with(|| Tracked {
                    live: true,
                    pane: owner.pane.into(),
                    agent: session.agent,
                    log: usage::Log::default(),
                });
                t.pane = owner.pane.into();
            }
        }
        for (path, t) in &mut self.logs {
            if !included(&t.pane) {
                continue;
            }
            // Read once more after exit to pick up the final usage record.
            let live = active.contains(path);
            if (t.live || live) && t.log.refresh(path).is_err() {
                self.empty = "Cannot read the session log.";
            }
            t.live = live;
            if t.log.tokens == usage::Tokens::default() {
                continue;
            }
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            let id = stem.rsplit('-').next().unwrap_or_default();
            let short: String = id
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(6)
                .collect();
            sessions.push(Session {
                pane: t.pane.clone(),
                name: format!("{} · {short}", t.agent.name()),
                model: t.log.model.clone(),
                micros: t.log.micros.map(|m| m.round() as u64),
                estimated: true,
                input: t.log.tokens.input,
                output: t.log.tokens.output,
            });
        }
        sessions.sort_by(|a, b| b.micros.cmp(&a.micros).then_with(|| a.name.cmp(&b.name)));
        let total = sessions
            .iter()
            .filter_map(|s| s.micros)
            .fold(0, u64::saturating_add);
        let partial = sessions.iter().any(|s| s.micros.is_none());
        let estimated = sessions.iter().any(|s| s.estimated);
        self.total = if partial && total == 0 {
            "Unpriced".into()
        } else if partial {
            format!("{} priced", usd(total))
        } else if estimated {
            format!("≈ {}", usd(total))
        } else {
            usd(total)
        };
        self.metric = if partial || total == 0 {
            "Token share"
        } else {
            "Cost share"
        };
        self.slices.clear();
        Ok(sessions
            .into_iter()
            .enumerate()
            .map(|(i, s)| {
                self.slices.push(if partial || total == 0 {
                    s.input.saturating_add(s.output) as f64
                } else {
                    s.micros.unwrap_or_default() as f64
                });
                Row {
                    key: format!("{}/{}", s.pane, s.name),
                    target: s.pane,
                    color: PALETTE[i % PALETTE.len()],
                    label: s.name,
                    value: match s.micros {
                        None => "Unpriced".into(),
                        Some(n) if s.estimated => format!("≈ {}", usd(n)),
                        Some(n) => usd(n),
                    },
                    detail: format!("{}  ↑ {}  ↓ {}", s.model, s.input, s.output),
                }
            })
            .collect())
    }

    pub fn chart(&self, buf: &mut Buffer, rows: &[Row]) -> u16 {
        let area = buf.area;
        if area.height < 4 {
            return 0;
        }
        if area.height < 10 || area.width < 28 {
            Line::from(format!(" Total  {}", self.total))
                .fg(GREEN)
                .render(Rect::new(0, 1, area.width, 1), buf);
            return 1;
        }
        let h = (area.height / 3).clamp(4, 9);
        let slices = rows
            .iter()
            .zip(&self.slices)
            .filter(|(_, n)| **n > 0.)
            .map(|(row, n)| PieSlice::new(row.label.as_str(), *n, row.color))
            .collect::<Vec<_>>();
        let w = (h * 2 + 2).min(area.width / 2);
        if !slices.is_empty() {
            PieChart::new(slices)
                .show_legend(false)
                .show_percentages(false)
                .high_resolution(true)
                .pie_char('●')
                .style(Style::default().bg(PANEL))
                .render(Rect::new(1, 1, w, h), buf);
        }
        let x = w + 2;
        let y = h / 2;
        let text = |line| Rect::new(x, line, area.width.saturating_sub(x), 1);
        Line::from(self.metric).fg(MUTED).render(text(y), buf);
        Line::from(self.total.as_str())
            .bold()
            .fg(GREEN)
            .render(text(y + 1), buf);
        Line::from(format!(
            "{} session{}",
            rows.len(),
            if rows.len() == 1 { "" } else { "s" }
        ))
        .fg(MUTED)
        .render(text(y + 2), buf);
        h
    }
}
