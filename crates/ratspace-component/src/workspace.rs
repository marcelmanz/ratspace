//! Read the launching pane or opt into the whole Ratspace workspace.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    time::Duration,
};

/// Which panes to request. This is a data filter, not a permission boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// All panes linked to this component, independent of keyboard focus.
    #[default]
    Pane,
    /// All panes in this Ratspace instance.
    Workspace,
}

impl Scope {
    /// Initial scope selected by the launcher.
    pub fn current() -> Self {
        match std::env::var("RATSPACE_COMPONENT_SCOPE").as_deref() {
            Ok("workspace") => Self::Workspace,
            _ => Self::Pane,
        }
    }

    /// Notify the compositor when changing the scope of a running component.
    /// Workspace components survive when their original pane closes.
    pub fn activate(self) -> io::Result<()> {
        let id = std::env::var("RATSPACE_PANE")
            .map_err(|_| io::Error::other("missing RATSPACE_PANE"))?;
        call("component.scope", &json!({"id": id, "scope": self}))?;
        Ok(())
    }

    /// Request a snapshot. A closed source yields empty lists, never another pane.
    pub fn snapshot(self) -> io::Result<Value> {
        match self {
            Self::Pane => call("component.snapshot", &json!({"id":component_id()?})),
            Self::Workspace => call("workspace.snapshot", &json!({})),
        }
    }
}

pub(crate) fn component_id() -> io::Result<String> {
    std::env::var("RATSPACE_PANE").map_err(|_| io::Error::other("missing RATSPACE_PANE"))
}

/// Identity on the machine that owns an imported input. File paths in
/// this input's state refer to that machine, even if a local path matches.
#[derive(Deserialize, Debug)]
pub struct RemoteInput {
    pub target: String,
    pub pane: String,
    pub connected: bool,
    pub graphical: bool,
}

#[derive(Deserialize, Debug)]
pub struct Input {
    #[serde(default)]
    pub remote: Option<RemoteInput>,
    #[serde(default)]
    pub title: String,
    pub id: String,
    pub component: Option<String>,
    /// The currently visible graphical app, if any, over this pane.
    #[serde(default)]
    pub app: Option<String>,
    /// A graphical child window has no underlying terminal to accept input.
    #[serde(default)]
    pub dialog: bool,
    pub cwd: Option<std::path::PathBuf>,
    pub data: Value,
    /// Latest values by state port name. Signals and samples are never retained.
    #[serde(default)]
    pub state: std::collections::BTreeMap<String, Value>,
}

impl Input {
    /// Whether this input currently exposes a terminal that can receive text.
    pub fn is_terminal(&self) -> bool {
        self.component.is_none()
            && !self.dialog
            && self.app.is_none()
            && self
                .remote
                .as_ref()
                .is_none_or(|r| r.connected && !r.graphical)
    }
}

/// Current input panes in connection order, including their latest published values.
pub fn inputs() -> io::Result<Vec<Input>> {
    serde_json::from_value(call("component.inputs", &json!({"id":component_id()?}))?)
        .map_err(io::Error::other)
}

/// Show a short caption next to the component name. An empty string clears it.
pub fn set_title(title: &str) -> io::Result<()> {
    call(
        "component.title",
        &json!({"id":component_id()?,"title":title}),
    )
    .map(|_| ())
}

/// Replace this component's latest JSON value and wake connected consumers.
pub fn publish(data: &Value) -> io::Result<()> {
    call(
        "component.publish",
        &json!({"id":component_id()?,"data":data}),
    )
    .map(|_| ())
}

/// Call a workspace method on the instance that launched this component.
pub fn call(method: &str, params: &Value) -> io::Result<Value> {
    let path = std::env::var_os("RATSPACE_SOCKET")
        .ok_or_else(|| io::Error::other("missing RATSPACE_SOCKET"))?;
    Ok(request(UnixStream::connect(path)?, method, params)?.0)
}

#[doc(hidden)]
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
#[doc(hidden)]
pub const MAX_REQUEST: usize = 64 * 1024;

/// Shared with the CLI, which retains the reader for event subscriptions.
#[doc(hidden)]
pub fn request(
    mut stream: UnixStream,
    method: &str,
    params: &Value,
) -> io::Result<(Value, BufReader<UnixStream>)> {
    stream.set_read_timeout(Some(
        if matches!(method, "workspace.import" | "workspace.browse") {
            Duration::from_secs(30)
        } else {
            REQUEST_TIMEOUT
        },
    ))?;
    stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;
    let mut request =
        serde_json::to_vec(&json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params}))?;
    request.push(b'\n');
    if request.len() > MAX_REQUEST {
        return Err(io::Error::other("API request exceeds 64 KiB"));
    }
    stream.write_all(&request)?;
    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    if reader.read_line(&mut line)? == 0 {
        return Err(io::Error::other(
            "Ratspace closed the connection without a response",
        ));
    }
    let mut response: Value = serde_json::from_str(&line)?;
    if response["jsonrpc"] != "2.0" || response["id"] != 1 {
        return Err(io::Error::other("unexpected response from Ratspace"));
    }
    if let Some(error) = response.get("error") {
        return Err(io::Error::other(
            error["message"]
                .as_str()
                .unwrap_or("API request failed")
                .to_owned(),
        ));
    }
    let result = response
        .get_mut("result")
        .ok_or_else(|| io::Error::other("missing result from Ratspace"))?
        .take();
    Ok((result, reader))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_defaults_to_the_source_and_rejects_unknown_values() {
        assert_eq!(Scope::default(), Scope::Pane);
        assert_eq!(serde_json::to_value(Scope::Pane).unwrap(), "pane");
        assert_eq!(serde_json::to_value(Scope::Workspace).unwrap(), "workspace");
        assert!(serde_json::from_str::<Scope>(r#""all""#).is_err());
    }
}
