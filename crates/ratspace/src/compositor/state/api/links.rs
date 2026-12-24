//! Component inputs form a directed acyclic graph. Mutations run on the compositor loop.
use super::{PaneId, Request, RpcError, State, Value, json};
use ratspace_component::workspace::Scope;
use rustc_hash::FxHashSet;

impl State {
    pub(in crate::compositor::state) fn set_link(
        &mut self,
        source: PaneId,
        target: PaneId,
        connect: bool,
    ) -> Result<(), RpcError> {
        let mux = self
            .multiplexer
            .as_mut()
            .ok_or_else(|| RpcError::not_found("workspace"))?;
        let dest = mux
            .pane(target)
            .filter(|p| p.is_open() && p.scope().is_some())
            .ok_or_else(|| RpcError::not_found("component"))?;
        if self.closing_panes.contains(&source)
            || self.closing_panes.contains(&target)
            || !mux.pane(source).is_some_and(|p| p.is_open())
        {
            return Err(RpcError::not_found("source or target"));
        }
        if dest.sources.contains(&source) == connect {
            return Ok(());
        }
        if connect {
            let mut seen = FxHashSet::default();
            let mut stack = vec![source];
            while let Some(id) = stack.pop() {
                if id == target {
                    return Err(RpcError::invalid("a connection would create a cycle"));
                }
                if seen.insert(id)
                    && let Some(p) = mux.pane(id)
                {
                    stack.extend_from_slice(&p.sources);
                }
            }
        } else if dest.sources.len() == 1 && dest.scope() == Some(Scope::Pane) {
            return Err(RpcError::invalid(
                "connect another pane or switch to workspace scope first",
            ));
        }
        let dest = mux.pane_mut(target).unwrap();
        if connect {
            dest.sources.push(source)
        } else {
            dest.sources.retain(|id| *id != source);
            if let Some(renderer) = &mut self.terminal_renderer {
                renderer.transfers.disconnect(source, target);
            }
        }
        dest.invalidate();
        self.redraw_terminal()?;
        self.request_redraw();
        Ok(())
    }

    pub(super) fn api_links(&mut self, request: &Request) -> Result<Value, RpcError> {
        let id = PaneId::from_external(request.numeric_id("pane")?)
            .ok_or_else(|| RpcError::invalid("invalid pane id"))?;
        let mux = self
            .multiplexer
            .as_ref()
            .ok_or_else(|| RpcError::not_found("workspace"))?;
        let pane = mux
            .pane(id)
            .filter(|p| p.component_name().is_some())
            .ok_or_else(|| RpcError::not_found("component"))?;
        match request.method.as_str() {
            "component.snapshot" => {
                let snapshot = self.api_snapshot(Some(&pane.sources))?;
                if !self.host.headless
                    && let Some(renderer) = &mut self.terminal_renderer
                {
                    renderer.transfers.snapshot(&pane.sources, id, &snapshot);
                }
                Ok(snapshot)
            }
            "component.inputs" => {
                let inputs = pane.sources.iter().filter_map(|&source| {
                    let p = mux.pane(source)?;
                    let cwd = p.working_directory();
                    let input = json!({
                        "id": source.external(),
                        "component": p.component_name(),
                        "cwd": cwd.as_deref().and_then(std::path::Path::to_str),
                        "data": p.output,
                    });
                    if !self.host.headless
                        && let Some(renderer) = &mut self.terminal_renderer
                    {
                        renderer.transfers.inputs(source, id, &input);
                    }
                    Some(input)
                });
                Ok(Value::Array(inputs.collect()))
            }
            "component.title" => {
                let title = request.params["title"]
                    .as_str()
                    .filter(|s| s.len() <= 1024 && !s.contains(char::is_control))
                    .ok_or_else(|| {
                        RpcError::invalid("expected a single-line title up to 1024 bytes")
                    })?;
                if let Some(pane) = self.multiplexer.as_mut().and_then(|mux| mux.pane_mut(id))
                    && pane.set_component_title(title)
                {
                    self.redraw_terminal()?;
                    self.request_redraw();
                }
                Ok(json!({"title":title}))
            }
            "component.publish" => {
                let data = request
                    .params
                    .get("data")
                    .ok_or_else(|| RpcError::invalid("missing data"))?;
                if data != &pane.output {
                    if data.to_string().len() > 8192 {
                        return Err(RpcError::invalid("published data exceeds 8 KiB"));
                    }
                    if let Some(mux) = self.multiplexer.as_mut() {
                        mux.publish(id, data.clone());
                    }
                }
                Ok(json!({"published": true}))
            }
            _ => {
                let source = request.params["source"]
                    .as_str()
                    .ok_or_else(|| RpcError::invalid("source required"))?;
                let source = source
                    .strip_prefix("pane-")
                    .and_then(|n| n.parse().ok())
                    .and_then(PaneId::from_external)
                    .or_else(|| self.pane_by_label(source))
                    .ok_or_else(|| RpcError::not_found("source"))?;
                let connect = request.method == "component.connect";
                self.set_link(source, id, connect)?;
                Ok(json!({"connected": connect, "source": source.external(), "id": id.external()}))
            }
        }
    }
}
