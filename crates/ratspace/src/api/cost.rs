//! Cumulative session reports, stored in integer millionths of a US dollar.
use super::RpcError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;

#[derive(clap::Subcommand)]
pub(crate) enum Command {
    /// List reported totals across the workspace or for one pane.
    List {
        #[arg(long)]
        pane: Option<String>,
    },
    /// Replace the totals for this session. Repeating a report is safe.
    Report {
        #[arg(long)]
        pane: Option<String>,
        #[command(flatten)]
        usage: Usage,
    },
}

fn micros(value: &str) -> Result<u64, String> {
    let (whole, frac) = value.split_once('.').unwrap_or((value, ""));
    if whole.is_empty()
        || frac.len() > 6
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err("expected a nonnegative USD amount with up to 6 decimal places".into());
    }
    format!("{whole}{frac:0<6}")
        .parse()
        .map_err(|_| "amount too large".into())
}

#[derive(clap::Args, Deserialize, Serialize)]
pub(crate) struct Usage {
    /// Agent run identifier, separate from the Ratspace desktop name.
    #[arg(
        long = "agent-session",
        visible_alias = "session-id",
        id = "agent_session"
    )]
    session: String,
    #[arg(long)]
    model: Option<String>,
    /// Cumulative USD amount, e.g. 0.045.
    #[arg(long="usd",value_parser=micros)]
    usd_micros: u64,
    #[arg(long, default_value_t = 0)]
    #[serde(default)]
    input_tokens: u64,
    #[arg(long, default_value_t = 0)]
    #[serde(default)]
    output_tokens: u64,
}

#[derive(Default)]
pub(crate) struct Ledger(VecDeque<(String, Usage)>);

impl Ledger {
    pub fn report(&mut self, pane: String, params: &Value) -> Result<Value, RpcError> {
        let usage: Usage = serde_json::from_value(params.clone()).map_err(|_| {
            RpcError::invalid("expected session, usd_micros and optional token counts and model")
        })?;
        let valid =
            |s: &str| !s.trim().is_empty() && s.len() <= 128 && !s.chars().any(char::is_control);
        if !valid(&usage.session)
            || usage.model.as_deref().is_some_and(|s| !valid(s))
            || usage.usd_micros > 1_000_000_000_000_000
        {
            return Err(RpcError::invalid("invalid session, model or amount"));
        }
        if let Some(i) = self
            .0
            .iter()
            .position(|(id, u)| *id == pane && u.session == usage.session)
        {
            self.0.remove(i);
        } else if self.0.len() == 256 {
            self.0.pop_back();
        }
        let report = json!(usage);
        self.0.push_front((pane, usage));
        Ok(report)
    }

    pub fn list(&self, id: Option<&str>) -> Value {
        let mut total = 0;
        let mut sessions = Vec::new();
        for (pane, usage) in &self.0 {
            if id.is_some_and(|id| id != pane) {
                continue;
            }
            let mut item = json!(usage);
            item["pane"] = json!(pane);
            total += usage.usd_micros;
            sessions.push(item);
        }
        json!({"usd_micros":total,"sessions":sessions})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_decimal_and_idempotent_updates() {
        assert_eq!(micros("2.000001").unwrap(), 2_000_001);
        assert!(micros("-0.1").is_err());
        assert!(micros("1.1234567").is_err());
        let mut ledger = Ledger::default();
        for (id, amount) in [("pane-1", 20), ("pane-1", 30), ("pane-2", 40)] {
            ledger
                .report(id.into(), &json!({"session":"dev","usd_micros":amount}))
                .unwrap();
        }
        assert_eq!(ledger.list(None)["usd_micros"], 70);
        assert_eq!(ledger.list(Some("pane-1"))["usd_micros"], 30);
    }
}
