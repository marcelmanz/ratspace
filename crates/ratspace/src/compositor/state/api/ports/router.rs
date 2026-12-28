//! Compile the pane graph into matching destinations when links or declarations
//! change. A PTY read with no consumers only pays for a lookup.
use super::{Kind, Message, PaneId, PortSpec, Ports, Receipt, Subscriber, Value, json};
use crate::{compositor::transfers::Transfers, multiplexer::Multiplexer};
use ratspace_component::ports::{TERMINAL_OUTPUT, Update};
use rustc_hash::FxHashMap;
use std::sync::Arc;

#[derive(Default)]
pub struct Router {
    pub(super) inputs: FxHashMap<PaneId, Vec<PortSpec>>,
    pub(super) outputs: FxHashMap<PaneId, FxHashMap<String, Output>>,
}

pub(super) struct Output {
    pub(super) spec: PortSpec,
    pub(super) peers:
        FxHashMap<u64, std::sync::mpsc::SyncSender<crate::api::server::stream::Sample>>,
    targets: Vec<PaneId>,
    pub(super) watchers: Vec<Subscriber>,
    sequence: u64,
    pub(super) latest: Option<Arc<Message>>,
}

impl Output {
    fn new(spec: PortSpec) -> Self {
        Self {
            spec,
            peers: FxHashMap::default(),
            targets: Vec::new(),
            watchers: Vec::new(),
            sequence: 0,
            latest: None,
        }
    }

    fn connect(&mut self, target: PaneId, pane: &crate::multiplexer::Pane) {
        if self.targets.contains(&target) {
            return;
        }
        self.targets.push(target);
        if let Some(message) = &self.latest {
            pane.deliver(Update::Data(message.clone()));
        }
    }

    pub(super) fn interested(&self) -> bool {
        !self.peers.is_empty() || !self.targets.is_empty() || !self.watchers.is_empty()
    }

    pub(super) fn emit(
        &mut self,
        source: PaneId,
        data: Value,
        mux: &Multiplexer,
        mut transfers: Option<&mut Transfers>,
        receipt: &mut Receipt,
    ) {
        receipt.sequence = self.sequence;
        if self.latest.as_ref().is_some_and(|last| last.data == data) {
            return;
        }
        self.sequence += 1;
        receipt.sequence = self.sequence;
        if self.spec.kind != Kind::State && !self.interested() {
            return;
        }
        let message = Arc::new(Message {
            source: source.external(),
            port: self.spec.clone(),
            sequence: self.sequence,
            data,
        });
        if self.spec.kind == Kind::State {
            self.latest = Some(message.clone());
        }
        for tx in self.peers.values() {
            let _ = tx.try_send(crate::api::server::stream::Sample::Port(
                source.number(),
                message.clone(),
            ));
        }
        for &target in &self.targets {
            if mux.pane(source).is_some_and(|p| p.remote().is_some())
                && mux.pane(target).is_some_and(|p| p.remote().is_some())
            {
                continue;
            }
            if mux
                .pane(target)
                .is_some_and(|pane| pane.deliver(Update::Data(message.clone())))
            {
                receipt.delivered += 1;
                if let Some(renderer) = transfers.as_deref_mut() {
                    renderer.delivery(source, target);
                }
            } else {
                receipt.dropped += 1;
            }
        }
        if !self.watchers.is_empty() {
            let notification =
                Arc::new(json!({"jsonrpc":"2.0","method":"component.message","params":message}));
            self.watchers
                .retain(|watcher| watcher.send(notification.clone()));
        }
    }
}

impl Router {
    pub fn state(&self, id: PaneId) -> Value {
        Value::Object(
            self.outputs
                .get(&id)
                .into_iter()
                .flat_map(|ports| ports.iter())
                .filter_map(|(name, output)| {
                    Some((name.clone(), output.latest.as_ref()?.data.clone()))
                })
                .collect(),
        )
    }

    pub(in crate::compositor::state::api) fn describe(&self, id: PaneId, terminal: bool) -> Ports {
        let inputs = self.inputs.get(&id).cloned().unwrap_or_default();
        let mut outputs: Vec<_> = self
            .outputs
            .get(&id)
            .into_iter()
            .flat_map(|ports| ports.values())
            .map(|out| out.spec.clone())
            .collect();
        if terminal && !outputs.iter().any(|port| port.name == "terminal.output") {
            outputs.push(TERMINAL_OUTPUT.spec());
        }
        for port in &super::PROGRAM_PORTS {
            if !outputs.iter().any(|out| out.name == port.name()) {
                outputs.push(port.spec());
            }
        }
        outputs.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        Ports { inputs, outputs }
    }

    // Registration can arrive in either order. Replay retained state only on
    // newly matching routes, including when a component restarts in place.
    pub(super) fn register(&mut self, id: PaneId, ports: Ports, mux: &Multiplexer) {
        self.inputs.insert(id, ports.inputs);
        for spec in ports.outputs {
            self.declare(id, spec, mux);
        }
        if let Some(pane) = mux.pane(id) {
            for &source in &pane.sources {
                self.connect(source, id, mux);
            }
        }
    }

    pub(super) fn declare(&mut self, source: PaneId, spec: PortSpec, mux: &Multiplexer) {
        let mut output = Output::new(spec);
        for (&target, inputs) in &self.inputs {
            if !(mux.pane(source).is_some_and(|p| p.remote().is_some())
                && mux.pane(target).is_some_and(|p| p.remote().is_some()))
                && inputs.contains(&output.spec)
                && let Some(pane) = mux.pane(target)
                && pane.sources.contains(&source)
            {
                output.connect(target, pane);
            }
        }
        self.outputs
            .entry(source)
            .or_default()
            .insert(output.spec.name.clone(), output);
    }

    pub(super) fn ensure_program(
        &mut self,
        source: PaneId,
        port: &super::Port<Value>,
        mux: &Multiplexer,
    ) -> &mut Output {
        let name = port.name();
        if !self
            .outputs
            .get(&source)
            .is_some_and(|outputs| outputs.contains_key(name))
        {
            self.declare(source, port.spec(), mux);
        }
        self.outputs
            .get_mut(&source)
            .unwrap()
            .get_mut(name)
            .unwrap()
    }

    pub(super) fn terminal(&mut self, source: PaneId) {
        let outputs = self.outputs.entry(source).or_default();
        if !outputs.contains_key("terminal.output") {
            outputs.insert(
                "terminal.output".into(),
                Output::new(TERMINAL_OUTPUT.spec()),
            );
        }
    }

    pub fn connect(&mut self, source: PaneId, target: PaneId, mux: &Multiplexer) {
        let Some(pane) = mux.pane(target) else { return };
        if self
            .inputs
            .get(&target)
            .is_some_and(|ports| ports.iter().any(|p| p.name == "terminal.output"))
            && mux.pane(source).is_some_and(|p| p.terminal().is_some())
        {
            self.terminal(source);
        }
        if let Some(outputs) = self.outputs.get_mut(&source)
            && let Some(inputs) = self.inputs.get(&target)
        {
            for input in inputs {
                if let Some(out) = outputs.get_mut(&input.name)
                    && out.spec == *input
                {
                    out.connect(target, pane);
                }
            }
        }
    }

    pub fn disconnect(&mut self, source: PaneId, target: PaneId, mux: &Multiplexer) {
        if let Some(outputs) = self.outputs.get_mut(&source) {
            for output in outputs.values_mut() {
                output.targets.retain(|id| *id != target);
            }
        }
        if self
            .inputs
            .get(&target)
            .is_some_and(|ports| !ports.is_empty())
            && let Some(pane) = mux.pane(target)
        {
            pane.deliver(Update::Disconnected(source.external()));
        }
    }

    pub(super) fn forget(&mut self, id: PaneId, mux: &Multiplexer) {
        self.inputs.remove(&id);
        self.outputs.remove(&id);
        if let Some(pane) = mux.pane(id) {
            for &source in &pane.sources {
                self.disconnect(source, id, mux);
            }
        }
        for (&target, inputs) in &self.inputs {
            if !inputs.is_empty()
                && let Some(pane) = mux.pane(target)
                && pane.sources.contains(&id)
            {
                pane.deliver(Update::Disconnected(id.external()));
            }
        }
    }

    pub fn prune_watchers(&mut self) -> usize {
        self.outputs
            .values_mut()
            .flat_map(|outputs| outputs.values_mut())
            .map(|output| {
                output.watchers.retain(Subscriber::connected);
                output.watchers.len()
            })
            .sum()
    }
}
