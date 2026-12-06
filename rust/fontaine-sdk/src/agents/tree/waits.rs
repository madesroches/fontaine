use super::*;

impl Inner {
    /// The resolved id and node of `to`, which `caller` must have started.
    pub(super) fn owned_node(
        &self,
        caller: &str,
        to: &str,
    ) -> Result<(String, &Node), AgentWaitError> {
        let id = self.resolve_target(to);
        let node = self.nodes.get(id.as_str()).ok_or(AgentWaitError::Unknown)?;
        if node.info.parent.as_deref() != Some(caller) {
            return Err(AgentWaitError::NotYours);
        }
        Ok((id, node))
    }
}

impl AgentTree {
    /// The id of `id` (an id or name) when `caller` started it.
    pub fn owned_child(&self, caller: &str, id: &str) -> Result<String, AgentWaitError> {
        self.lock().owned_node(caller, id).map(|(id, _)| id)
    }

    /// Where `id` stands for `caller`, who must have started it.
    pub(super) fn agent_state(&self, caller: &str, id: &str) -> Result<AgentState, AgentWaitError> {
        let inner = self.lock();
        let (id, node) = inner.owned_node(caller, id)?;
        let id = id.as_str();
        if node.status.is_running() {
            return Ok(AgentState::Running {
                age: node.started.elapsed().saturating_sub(inner.paused_in(node)),
                on_permission: node.live_status() == ChildStatus::WaitingOnPermission,
            });
        }
        // The report is queued before the node leaves the running state, and a kill can land
        // between the two, so a queued report decides over a killed status.
        let queued = inner.nodes.get(caller).is_some_and(|parent| {
            parent
                .inbox
                .iter()
                .any(|note| note.kind == NotificationKind::Report && note.from == id)
        });
        let delivery = if queued {
            AgentDelivery::Queued
        } else if node.status == ChildStatus::Killed {
            AgentDelivery::Killed
        } else {
            AgentDelivery::AlreadyDelivered
        };
        let idle = is_idle(node);
        let status = if idle && node.status == ChildStatus::Done {
            "idle".to_owned()
        } else {
            node.status.as_str().to_owned()
        };
        Ok(AgentState::Ended {
            status,
            delivery,
            wakeable: idle,
        })
    }
}

impl AgentWaits for AgentTree {
    fn wait<'a>(
        &'a self,
        caller: &'a str,
        id: &'a str,
        wait: Option<Duration>,
    ) -> BoxFuture<'a, Result<AgentState, AgentWaitError>> {
        Box::pin(async move {
            // A wait too long to represent has no deadline either.
            let deadline = wait.and_then(|wait| tokio::time::Instant::now().checked_add(wait));
            loop {
                // Register before looking, or a change in between is missed.
                let changed = self.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                let state = self.agent_state(caller, id)?;
                if matches!(state, AgentState::Ended { .. }) {
                    return Ok(state);
                }
                match (wait, deadline) {
                    (Some(_), Some(at)) if tokio::time::Instant::now() >= at => {
                        return Ok(state);
                    }
                    (Some(_), Some(at)) => {
                        tokio::select! {
                            () = &mut changed => {}
                            () = tokio::time::sleep_until(at) => {}
                        }
                    }
                    _ => changed.await,
                }
            }
        })
    }
}
