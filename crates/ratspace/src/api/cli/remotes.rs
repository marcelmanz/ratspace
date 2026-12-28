//! Show local trust separately from configured SSH aliases and live connections.
use super::table::Listing;
use crate::session::{discovery, profiles};
use anyhow::{Context, Result};

pub(super) fn list(host: Option<&str>, json: bool) -> Result<()> {
    if let Some(host) = host {
        let sessions = discovery::sessions(host)?;
        if json {
            println!("{sessions}");
            return Ok(());
        }
        let mut table = Listing::new(["Session", "Attach"]);
        let prefix = if host == "local" {
            String::new()
        } else {
            format!("{host}:")
        };
        for name in sessions.as_array().context("invalid session list")? {
            let name = name.as_str().context("invalid session name")?;
            table.row([name, &format!("ratspace attach {prefix}{name}")]);
        }
        return table.print(&format!("No running sessions on {host}."));
    }
    let machines = discovery::inventory(&profiles::load()?, true)?;
    if json {
        let rows: Vec<_> = machines
            .iter()
            .map(|(host, machine)| {
                serde_json::json!({
                    "host": host, "transport": machine.transport(), "ssh": machine.ssh,
                    "paired": machine.device_id.is_some(), "device_id": machine.device_id,
                })
            })
            .collect();
        println!("{}", serde_json::to_string(&rows)?);
        return Ok(());
    }
    let mut rows: Vec<_> = machines.into_iter().collect();
    rows.sort_by_key(|(_, machine)| machine.device_id.is_none());
    let mut table = Listing::new(["Host", "Paired", "Transport", "Device ID"]);
    table.hide_below(3, 52);
    for (host, machine) in rows {
        let paired = machine.device_id.is_some();
        let transport = match (paired, machine.ssh) {
            (true, true) => "P2P + SSH",
            (true, false) => "P2P",
            (false, _) => "SSH",
        };
        let id = machine.device_id.as_deref().unwrap_or("-");
        table.row([
            &host,
            if paired { "Yes" } else { "No" },
            transport,
            id.get(..12).unwrap_or(id),
        ]);
    }
    table.print("No paired devices or SSH hosts.")
}

#[cfg(feature = "p2p")]
pub(super) fn devices(json: bool) -> Result<()> {
    let devices = crate::p2p::devices()?;
    if json {
        let rows: Vec<_> = devices
            .iter()
            .map(|(name, id)| serde_json::json!({"name":name, "id":id}))
            .collect();
        println!("{}", serde_json::to_string(&rows)?);
        return Ok(());
    }
    let mut table = Listing::new(["Paired device", "Device ID"]);
    for (name, id) in devices {
        table.row([&name, &id]);
    }
    table.print("No paired devices. Run ratspace pair to invite one.")
}
