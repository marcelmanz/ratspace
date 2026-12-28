//! Map live sockets to the app or shell that owns them, without probing any ports.
mod linux;

use super::monitor::{BLUE, GREEN, Row, Snapshot};
use ratspace_component::workspace::Scope;
use rustc_hash::FxHashMap;

use super::processes::roots;

pub(super) fn rows(snapshot: &Snapshot, scope: Scope) -> anyhow::Result<Vec<Row>> {
    let roots = roots(snapshot, scope);
    if roots.is_empty() && scope == Scope::Pane {
        anyhow::bail!("Source process unavailable");
    }
    let owners = linux::socket_owners(roots)?;
    let sockets = linux::sockets(&owners)?;
    let mut processes = FxHashMap::default();
    let mut rows = vec![];
    for socket in sockets {
        let (pid, owner) = owners[&socket.inode];
        let name = owner
            .name
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| {
                processes
                    .entry(pid)
                    .or_insert_with(|| linux::process_name(pid))
            })
            .replace(char::is_control, "");
        let (state, color, mut detail) = if socket.peer.port() != 0 {
            ("connected", BLUE, format!("→ {}", socket.peer))
        } else {
            let state = if socket.protocol == "TCP" {
                "listen"
            } else {
                "bound"
            };
            (state, GREEN, socket.local.to_string())
        };
        if scope == Scope::Workspace {
            detail = format!("{}  {detail}", snapshot.title(owner.pane));
        }
        rows.push(Row {
            review: None,
            key: socket.inode.to_string(),
            target: owner.app.unwrap_or(owner.pane).to_owned(),
            label: format!(":{:<5}  {name}", socket.local.port()),
            value: format!("{} {state}", socket.protocol),
            color,
            detail,
        });
    }
    Ok(rows)
}
