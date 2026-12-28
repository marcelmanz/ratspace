//! Typed component traffic is separate from the coalesced workspace event feed.
//! Nothing here is checkpointed. Only the links survive a restart.
mod remote;
mod router;
mod validate;

use super::{PaneId, Request, RpcError, State, Subscriber, Value, json};
use ratspace_component::ports::{
    Kind, Message, PROGRAM_ATTENTION, PROGRAM_COMPLETED, PROGRAM_STATUS, PROGRAM_USAGE, Port,
    PortSpec, Ports, Receipt,
};
pub(super) use router::Router;

const PROGRAM_PORTS: [Port<Value>; 4] = [
    PROGRAM_STATUS,
    PROGRAM_ATTENTION,
    PROGRAM_COMPLETED,
    PROGRAM_USAGE,
];

fn program_port(name: &str) -> Option<&'static Port<Value>> {
    PROGRAM_PORTS.iter().find(|port| port.name() == name)
}

impl State {
    fn port_source(&self, request: &Request) -> Result<PaneId, RpcError> {
        let selector = request.required_id()?;
        let id = if selector.starts_with("pane-") {
            PaneId::from_external(request.numeric_id("pane")?)
        } else {
            self.pane_by_label(selector)
        }
        .ok_or_else(|| RpcError::not_found("pane"))?;
        let pane = self
            .multiplexer
            .as_ref()
            .and_then(|mux| mux.pane(id))
            .filter(|pane| pane.is_open() && !self.closing_panes.contains(&id))
            .ok_or_else(|| RpcError::not_found("pane"))?;
        if let Some(pid) = request.params.get("pid")
            && (pid.as_u64().is_none() || pid.as_u64() != pane.process_id().map(u64::from))
        {
            return Err(RpcError::invalid("source process was replaced"));
        }
        Ok(id)
    }

    pub(super) fn api_ports(&mut self, request: &mut Request) -> Result<Value, RpcError> {
        let id = self.port_source(request)?;
        let mux = self.multiplexer.as_ref().unwrap();
        let pane = mux.pane(id).unwrap();
        let terminal = pane.terminal().is_some();
        let router = &mut self.api.ports;
        match request.method.as_str() {
            "component.ports" => {
                let ports = router.describe(id, terminal);
                Ok(
                    json!({"id":id.external(), "inputs":ports.inputs, "outputs":ports.outputs,
                    "destination":pane.destination.map(|d|d.json()),"state":router.state(id)}),
                )
            }
            "component.register" => {
                if pane.component_name().is_none() || request.params.get("pid").is_none() {
                    return Err(RpcError::invalid("expected component pane and pid"));
                }
                let ports: Ports = serde_json::from_value(request.params["ports"].take())
                    .map_err(|_| RpcError::invalid("invalid port declarations"))?;
                validate::ports(&ports.inputs, true)?;
                validate::ports(&ports.outputs, false)?;
                if router.inputs.contains_key(&id) {
                    return Err(RpcError::invalid("component ports already registered"));
                }
                router.register(id, ports, mux);
                Ok(json!({"registered":true}))
            }
            _ => self.emit_port(id, &mut request.params, terminal),
        }
    }

    fn emit_port(
        &mut self,
        id: PaneId,
        params: &mut Value,
        terminal: bool,
    ) -> Result<Value, RpcError> {
        let name = params["name"]
            .as_str()
            .ok_or_else(|| RpcError::invalid("missing output name"))?;
        let kind: Kind = serde_json::from_value(params["kind"].clone())
            .map_err(|_| RpcError::invalid("expected state, signal or stream"))?;
        let outputs = self.api.ports.outputs.get(&id);
        let existing = outputs.and_then(|ports| ports.get(name));
        let ty = match params.get("type") {
            Some(Value::String(s)) => s.as_str(),
            None => {
                existing.map_or_else(|| validate::infer(params, kind), |out| out.spec.ty.as_str())
            }
            _ => return Err(RpcError::invalid("expected type name")),
        };
        let spec = PortSpec {
            name: name.into(),
            kind,
            ty: ty.into(),
        };
        validate::spec(&spec, false)?;
        if let Some(output) = existing {
            if output.spec != spec {
                return Err(RpcError::invalid("output kind or type mismatch"));
            }
        } else if !terminal {
            return Err(RpcError::invalid("undeclared component output"));
        } else if outputs.is_some_and(|ports| {
            ports
                .keys()
                .filter(|name| name.as_str() != "terminal.output" && program_port(name).is_none())
                .count()
                >= validate::MAX_PORTS
        }) {
            return Err(RpcError::invalid("too many outputs"));
        }
        let batch = match params.get("batch") {
            None => false,
            Some(Value::Bool(b)) => *b,
            _ => return Err(RpcError::invalid("batch must be a boolean")),
        };
        let data = params
            .get_mut("data")
            .ok_or_else(|| RpcError::invalid("missing data"))?
            .take();
        let values = validate::samples(&spec, data, batch)?;
        let animate = self.space.visible && !self.detached();
        let mux = self.multiplexer.as_ref().unwrap();
        let name = spec.name.clone();
        if existing.is_none() {
            self.api.ports.declare(id, spec, mux);
        }
        let output = self
            .api
            .ports
            .outputs
            .get_mut(&id)
            .and_then(|ports| ports.get_mut(&name))
            .ok_or_else(|| RpcError::not_found("output"))?;
        let mut receipt = Receipt::default();
        for sample in values {
            let transfers = self
                .terminal_renderer
                .as_mut()
                .filter(|_| animate)
                .map(|r| &mut r.transfers);
            output.emit(id, sample, mux, transfers, &mut receipt);
        }
        Ok(json!(receipt))
    }

    pub(super) fn watch_port(
        &mut self,
        request: &Request,
        subscriber: Subscriber,
    ) -> Result<Value, RpcError> {
        let id = self.port_source(request)?;
        let name = request.params["name"]
            .as_str()
            .ok_or_else(|| RpcError::invalid("missing output name"))?;
        let pane = self.multiplexer.as_ref().unwrap().pane(id).unwrap();
        let router = &mut self.api.ports;
        if name == "terminal.output" && pane.terminal().is_some() {
            router.terminal(id);
        } else if let Some(spec) = program_port(name) {
            router.ensure_program(id, spec, self.multiplexer.as_ref().unwrap());
        }
        let out = router
            .outputs
            .get_mut(&id)
            .and_then(|ports| ports.get_mut(name))
            .ok_or_else(|| RpcError::not_found("output"))?;
        out.watchers.push(subscriber);
        Ok(json!({"id":id.external(), "port":out.spec, "latest":out.latest}))
    }

    pub(super) fn program_output(&mut self, id: PaneId, port: Port<Value>, data: Value) {
        let animate = self.space.visible && !self.detached();
        let Some(mux) = &self.multiplexer else { return };
        let out = self.api.ports.ensure_program(id, &port, mux);
        let transfers = self
            .terminal_renderer
            .as_mut()
            .filter(|_| animate)
            .map(|r| &mut r.transfers);
        out.emit(id, data, mux, transfers, &mut Receipt::default());
    }

    pub(in crate::compositor::state) fn stream_terminal(&mut self, id: PaneId, bytes: &[u8]) {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let animate = self.space.visible && !self.detached();
        let Some(outputs) = self.api.ports.outputs.get_mut(&id) else {
            return;
        };
        let Some(out) = outputs
            .get_mut("terminal.output")
            .filter(|out| out.interested())
        else {
            return;
        };
        let transfers = self
            .terminal_renderer
            .as_mut()
            .filter(|_| animate)
            .map(|r| &mut r.transfers);
        out.emit(
            id,
            Value::String(STANDARD.encode(bytes)),
            self.multiplexer.as_ref().unwrap(),
            transfers,
            &mut Receipt::default(),
        );
    }

    pub(in crate::compositor::state) fn forget_ports(&mut self, id: PaneId) {
        if let Some(mux) = self.multiplexer.as_ref() {
            self.api.ports.forget(id, mux);
        }
    }
}
