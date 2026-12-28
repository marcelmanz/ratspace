//! Named ports on the existing pane connections. Matching uses the name, kind
//! and wire type, so independently built components can share a contract.
use crate::workspace;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{io, marker::PhantomData, sync::Arc};

/// Give a custom Serde type a stable, versioned name shared by producers and consumers.
pub trait Payload: Serialize + DeserializeOwned {
    const TYPE: &'static str;
}

macro_rules! payloads {
    ($($t:ty => $name:literal),*) => {$(
        impl Payload for $t { const TYPE: &'static str = $name; }
    )*};
}
payloads!(String => "string", bool => "bool", u64 => "u64", i64 => "i64",
          f64 => "number", () => "unit", Value => "json");

/// One chunk of raw terminal output, including any escape sequences.
#[derive(Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TerminalOutput(String);

impl Payload for TerminalOutput {
    const TYPE: &'static str = "bytes";
}

impl TerminalOutput {
    pub fn bytes(&self) -> io::Result<Vec<u8>> {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode(&self.0)
            .map_err(io::Error::other)
    }
}

/// Most urgent current report, or null after all records are cleared.
pub const PROGRAM_STATUS: Port<Value> = Port::state("program.status");
/// A new question, approval request or error.
pub const PROGRAM_ATTENTION: Port<Value> = Port::signal("program.attention");
/// A successful completion. Signals are never replayed on connect.
pub const PROGRAM_COMPLETED: Port<Value> = Port::signal("program.completed");
/// Most recent cumulative usage report, including its program session id.
pub const PROGRAM_USAGE: Port<Value> = Port::state("program.usage");

/// Opt in to the byte stream of connected terminals.
pub const TERMINAL_OUTPUT: Port<TerminalOutput> = Port::stream("terminal.output");

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Retain the latest distinct value and replay it to new connections.
    State,
    /// A one-shot action. Repeated identical actions are meaningful.
    Signal,
    /// Ordered, transient samples. A sequence gap indicates dropped samples.
    Stream,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortSpec {
    pub name: String,
    pub kind: Kind,
    #[serde(rename = "type")]
    pub ty: String,
}

/// A reusable typed declaration. Use the same port on either side of a connection.
pub struct Port<T> {
    name: &'static str,
    kind: Kind,
    marker: PhantomData<fn() -> T>,
}

impl<T: Payload> Port<T> {
    const fn new(name: &'static str, kind: Kind) -> Self {
        Self {
            name,
            kind,
            marker: PhantomData,
        }
    }

    pub const fn state(name: &'static str) -> Self {
        Self::new(name, Kind::State)
    }

    pub const fn signal(name: &'static str) -> Self {
        Self::new(name, Kind::Signal)
    }

    pub const fn stream(name: &'static str) -> Self {
        Self::new(name, Kind::Stream)
    }

    pub const fn name(&self) -> &'static str {
        self.name
    }

    pub fn spec(&self) -> PortSpec {
        PortSpec {
            name: self.name.into(),
            kind: self.kind,
            ty: T::TYPE.into(),
        }
    }

    /// Ignore other ports. A matching port with an invalid payload returns an error.
    pub fn read(&self, message: &Message) -> io::Result<Option<T>> {
        let port = &message.port;
        if port.name != self.name || port.kind != self.kind || port.ty != T::TYPE {
            return Ok(None);
        }
        T::deserialize(&message.data)
            .map(Some)
            .map_err(io::Error::other)
    }

    /// Publish from this pane. The receipt counts deliveries accepted by connected panes.
    pub fn send(&self, value: &T) -> io::Result<Receipt> {
        self.emit(serde_json::to_value(value)?, false)
    }

    /// Send a batch of ordered stream samples in a single workspace request.
    pub fn send_batch(&self, samples: &[T]) -> io::Result<Receipt> {
        if self.kind != Kind::Stream {
            return Err(io::Error::other("only streams support batches"));
        }
        if !(1..=64).contains(&samples.len()) {
            return Err(io::Error::other("expected 1 to 64 stream samples"));
        }
        self.emit(serde_json::to_value(samples)?, true)
    }

    fn emit(&self, data: Value, batch: bool) -> io::Result<Receipt> {
        let mut params = json!({
            "id": workspace::component_id()?, "name": self.name, "kind": self.kind,
            "type": T::TYPE, "batch":batch
        });
        params["data"] = data;
        if std::env::var_os("RATSPACE_COMPONENT_PROTOCOL").is_some() {
            params["pid"] = json!(std::process::id());
        }
        let reply = workspace::call("component.emit", &params)?;
        Ok(serde_json::from_value(reply)?)
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Ports {
    #[serde(default)]
    pub inputs: Vec<PortSpec>,
    #[serde(default)]
    pub outputs: Vec<PortSpec>,
}

impl Ports {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn input<T: Payload>(mut self, port: Port<T>) -> Self {
        self.inputs.push(port.spec());
        self
    }

    pub fn output<T: Payload>(mut self, port: Port<T>) -> Self {
        self.outputs.push(port.spec());
        self
    }

    pub(crate) fn register(self) -> io::Result<()> {
        if !self.inputs.is_empty() || !self.outputs.is_empty() {
            workspace::call(
                "component.register",
                &json!({
                    "id": workspace::component_id()?, "pid":std::process::id(), "ports": self
                }),
            )?;
        }
        Ok(())
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Receipt {
    pub delivered: usize,
    pub dropped: usize,
    pub sequence: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Message {
    pub source: String,
    pub port: PortSpec,
    /// Monotonic per output for the lifetime of the source process.
    pub sequence: u64,
    pub data: Value,
}

#[derive(Debug, Serialize, Deserialize)]
#[doc(hidden)]
pub enum Update {
    Data(Arc<Message>),
    Disconnected(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    struct Build {
        ok: bool,
    }

    impl Payload for Build {
        const TYPE: &'static str = "example.build.v1";
    }

    #[test]
    fn typed_reads_check_the_name_kind_contract_and_payload() {
        const BUILD: Port<Build> = Port::state("build");
        let mut message = Message {
            source: "pane-1".into(),
            port: BUILD.spec(),
            sequence: 1,
            data: json!({"ok":true}),
        };
        assert_eq!(BUILD.read(&message).unwrap(), Some(Build { ok: true }));
        assert_eq!(Port::<Value>::state("build").read(&message).unwrap(), None);
        assert_eq!(Port::<Build>::signal("build").read(&message).unwrap(), None);
        assert_eq!(Port::<Build>::state("other").read(&message).unwrap(), None);
        message.data = json!({"ok":12});
        assert!(BUILD.read(&message).is_err());
    }
}
