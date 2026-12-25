//! Registry requests can touch the filesystem and start processes. Keep them on
//! the connection worker so they cannot stall the caller's compositor.
use std::{os::unix::net::UnixStream, process::Command};

use serde_json::{Value, json};

use crate::{
    api::{Request, Response, RpcError},
    output::headless::VirtualSize,
    session::{self, Name},
};

pub(super) fn handle(request: Request) -> Response {
    match manage(&request) {
        Ok(value) => Response::success(request.id, value),
        Err(error) => Response::error(request.id, error.code, error.message),
    }
}

fn name(request: &Request) -> Result<Name, RpcError> {
    serde_json::from_value(request.params["name"].clone())
        .map_err(|_| RpcError::invalid("missing or invalid session name"))
}

/// Reserve the destination before handing anything to the current viewer.
/// A busy, missing or unresponsive host must leave the current connection intact.
pub(super) fn connect(request: &Request) -> Result<UnixStream, RpcError> {
    let name = name(request)?;
    let info = session::lookup(&name)?.ok_or_else(|| RpcError::not_found("session"))?;
    Ok(session::wire::connect(&info)?)
}

fn manage(request: &Request) -> Result<Value, RpcError> {
    if request.method == "session.list" {
        return Ok(json!(session::list()?));
    }
    if request.method == "session.saved" {
        return Ok(json!(session::store::saved()?));
    }
    let name = name(request)?;
    if request.method == "session.forget" {
        session::store::forget(name.clone())?;
        return Ok(json!({"forgotten":name}));
    }
    let size = match request.params.get("size") {
        None => None,
        Some(Value::String(size)) => {
            size.parse::<VirtualSize>().map_err(RpcError::invalid)?;
            Some(size.as_str())
        }
        _ => return Err(RpcError::invalid("expected size as WIDTHxHEIGHT")),
    };
    if request.method == "session.open"
        && let Some(info) = session::lookup(&name)?
    {
        return Ok(json!(info));
    }
    start(&request.method, &name, size).map_err(Into::into)
}

fn start(method: &str, name: &Name, size: Option<&str>) -> anyhow::Result<Value> {
    // Use the short-lived launcher as the parent. The new host outlives
    // either workspace and never becomes an unreaped child of this one.
    let mut command = Command::new(std::env::current_exe()?);
    if method == "session.create" {
        command.args(["session", "create"]);
    } else {
        command.arg("open");
    }
    command.arg(name.as_str()).arg("--json");
    if let Some(size) = size {
        command.arg("--size").arg(size);
    }
    let result = command.output()?;
    if !result.status.success() {
        anyhow::bail!("{}", String::from_utf8_lossy(&result.stderr).trim());
    }
    Ok(serde_json::from_slice(&result.stdout)?)
}
