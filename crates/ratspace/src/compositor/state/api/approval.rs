//! A decision belongs to one waiting connection. It is never terminal input and
//! it cannot survive the requester, the source pane, or a session restart.
use super::{PaneId, Request, RpcError, State, Subscriber, Value, json};
use std::sync::Arc;

pub(super) struct Pending {
    pub pane: PaneId,
    pub number: u64,
    pub question: String,
    listener: Subscriber,
}

impl Pending {
    pub fn live(&self) -> bool {
        self.listener.connected()
    }
}

impl State {
    pub(super) fn prune_approvals(&mut self) {
        let mut removed = Vec::new();
        self.api.approvals.retain(|entry| {
            let keep = entry.live()
                && !self.closing_panes.contains(&entry.pane)
                && self
                    .multiplexer
                    .as_ref()
                    .and_then(|mux| mux.pane(entry.pane))
                    .is_some_and(|p| p.is_open());
            if !keep {
                removed.push(entry.pane);
            }
            keep
        });
        for id in removed {
            self.approval_changed(id, None);
        }
    }

    pub(super) fn ask(&mut self, req: &Request, listener: Subscriber) -> Result<Value, RpcError> {
        let pane = PaneId::from_external(req.numeric_id("pane")?)
            .ok_or_else(|| RpcError::not_found("pane"))?;
        let question = req.params["question"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
            .ok_or_else(|| {
                RpcError::invalid("expected a single-line question of up to 512 bytes")
            })?;
        if self.closing_panes.contains(&pane)
            || !self
                .multiplexer
                .as_ref()
                .and_then(|m| m.pane(pane))
                .is_some_and(|p| p.is_open())
        {
            return Err(RpcError::not_found("pane"));
        }
        if self.api.approvals.iter().any(|a| a.pane == pane) {
            return Err(RpcError::invalid(
                "this pane already has a pending approval",
            ));
        }
        self.api.next_approval += 1;
        let number = self.api.next_approval;
        self.api.approvals.push(Pending {
            pane,
            number,
            question: question.into(),
            listener,
        });
        self.approval_changed(pane, Some(question));
        Ok(json!({"id":pane.external(),"request":number}))
    }

    pub(super) fn answer(&mut self, req: &Request) -> Result<Value, RpcError> {
        self.prune_approvals();
        let id = req.required_id()?;
        let approved = req.params["approved"]
            .as_bool()
            .ok_or_else(|| RpcError::invalid("expected approved boolean"))?;
        if let Some(remote) = self
            .multiplexer
            .as_ref()
            .and_then(|m| m.panes().find(|(p, _)| p.external() == id))
            .and_then(|(_, p)| p.remote())
        {
            let (n, _) = remote
                .approval
                .as_ref()
                .filter(|(n, _)| req.params["request"] == *n)
                .ok_or_else(|| RpcError::not_found("approval"))?;
            let sender = remote
                .sender
                .as_ref()
                .ok_or_else(|| RpcError::invalid("workspace offline"))?;
            sender
                .send(
                    ratspace_protocol::Kind::Action,
                    remote.id,
                    &format!("answer-{n}-{approved}"),
                )
                .map_err(|_| RpcError::invalid("workspace unavailable"))?;
            return Ok(json!({"id":id,"request":n,"approved":approved,"sent":true}));
        }
        let index = self
            .api
            .approvals
            .iter()
            .position(|a| a.pane.external() == id && req.params["request"] == a.number)
            .ok_or_else(|| RpcError::not_found("approval"))?;
        let entry = self.api.approvals.remove(index);
        self.approval_changed(entry.pane, None);
        let result = json!({"id":id,"request":entry.number,"approved":approved});
        if !entry.listener.send(Arc::new(
            json!({"jsonrpc":"2.0","method":"approval.decision","params":result}),
        )) {
            return Err(RpcError::not_found("requester"));
        }
        Ok(result)
    }
}
