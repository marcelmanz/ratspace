//! Shared conventions for automation components.
use ratspace_component::prelude::*;
use serde_json::json;
use std::path::PathBuf;

pub(super) const CHANGED: Port<serde_json::Value> = Port::signal("changed");
pub(super) const ROOT: Port<String> = Port::state("root");
pub(super) const ERRORS: Port<String> = Port::state("errors");
pub(super) const LATEST: Port<String> = Port::state("latest");
pub(super) const EXIT: Port<i64> = Port::signal("exit");

pub(super) fn directory() -> Option<PathBuf> {
    let inputs = workspace::inputs().ok()?;
    inputs
        .iter()
        .find(|i| i.remote.is_none() && i.component.as_deref() == Some("watcher"))
        .and_then(|i| i.state.get("root")?.as_str())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| inputs.into_iter().find_map(|i| i.cwd))
}

pub(super) fn status(app: &str, state: &str, message: &str) {
    if let Ok(id) = std::env::var("RATSPACE_PANE") {
        let message = message.replace(char::is_control, " ");
        let _ = workspace::call(
            "pane.status",
            &json!({"id":id,"status":{
            "app":app,"state":state,"message":&message[..message.floor_char_boundary(2048)]}}),
        );
    }
}

// Allow for JSON escaping in the 8 KiB per-port payload.
pub(super) fn tail(text: &str) -> String {
    let start = text.ceil_char_boundary(text.len().saturating_sub(4000));
    text[start..]
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}
