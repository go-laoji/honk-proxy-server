use super::Upstream;
use crate::{
    pool::FailedLease,
    selection::{Choice, Selector},
};
use hps_domain::{SelectionDecision, SelectionQuery};
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

pub(crate) type WorkerKey = [u8; 32];
pub(super) type Selection = (SelectionDecision, Option<Arc<Upstream>>, Option<WorkerUse>);

const MAX_BINDINGS: usize = 10_000;

#[derive(Default)]
pub(crate) struct WorkerLeases(Mutex<State>);

#[derive(Default)]
struct State {
    bindings: HashMap<WorkerKey, Binding>,
    active: HashMap<String, (WorkerKey, usize)>,
}

struct Binding {
    node: Arc<Upstream>,
    host: String,
    deadline: Instant,
    cancel: CancellationToken,
}

pub(super) struct WorkerUse {
    leases: Arc<WorkerLeases>,
    host: String,
    pub(super) deadline: Instant,
    pub(super) cancel: CancellationToken,
}

impl Drop for WorkerUse {
    fn drop(&mut self) {
        let mut state = self.leases.0.lock().unwrap();
        let (_, connections) = state.active.get_mut(&self.host).unwrap();
        *connections -= 1;
        if *connections == 0 {
            state.active.remove(&self.host);
        }
    }
}

fn host_key(upstream: &Upstream) -> String {
    let host = &upstream.config.host;
    host.parse::<IpAddr>().map_or_else(
        |_| host.trim_end_matches('.').to_ascii_lowercase(),
        |ip| ip.to_canonical().to_string(),
    )
}

impl WorkerLeases {
    pub(crate) fn live_ids(&self) -> HashSet<i64> {
        let now = Instant::now();
        self.0
            .lock()
            .unwrap()
            .bindings
            .values()
            .filter(|lease| lease.deadline > now)
            .filter_map(|lease| lease.node.lease_id())
            .collect()
    }

    pub(super) fn invalidate(&self, failed: &FailedLease) {
        self.0.lock().unwrap().bindings.retain(|_, lease| {
            let failed_node =
                lease.node.lease_id() == Some(failed.id) && lease.node.identity == failed.identity;
            if failed_node {
                lease.cancel.cancel();
            }
            !failed_node
        });
    }

    pub(super) fn select(
        self: &Arc<Self>,
        worker: WorkerKey,
        selector: &Selector,
        mut choices: Vec<Choice>,
        query: &SelectionQuery,
        commit: bool,
    ) -> Selection {
        let now = Instant::now();
        let mut state = self.0.lock().unwrap();
        if commit {
            state.bindings.retain(|_, lease| lease.deadline > now);
        }
        let is_bound = |choice: &Choice| {
            state.bindings.get(&worker).is_some_and(|lease| {
                lease.deadline > now
                    && lease.node.config.id == choice.upstream.config.id
                    && lease.node.identity == choice.upstream.identity
            })
        };
        // Check transport and lease availability before applying the group policy.
        // A destination routed elsewhere cannot take a worker off its live lease.
        for choice in &mut choices {
            if is_bound(choice) {
                choice
                    .reasons
                    .retain(|reason| reason != "insufficient_lifetime");
            }
        }
        let bound = choices.iter().any(|c| c.reasons.is_empty() && is_bound(c));
        let occupied = state
            .bindings
            .iter()
            .filter(|(key, lease)| **key != worker && lease.deadline > now)
            .map(|(_, lease)| lease.host.as_str())
            .collect::<HashSet<_>>();
        let capacity = state.bindings.contains_key(&worker)
            || state.bindings.values().filter(|b| b.deadline > now).count() < MAX_BINDINGS;
        for choice in &mut choices {
            let node = &choice.upstream;
            let host = host_key(node);
            if choice.reasons.is_empty() && node.deadline.is_some_and(|d| d <= now) {
                choice.reasons.push("expired".into());
            } else if !capacity {
                choice.reasons.push("worker_binding_capacity".into());
            } else if occupied.contains(host.as_str())
                || state
                    .active
                    .get(&host)
                    .is_some_and(|(owner, _)| *owner != worker)
            {
                choice.reasons.push("worker_lease_in_use".into());
            } else if bound && !is_bound(choice) {
                choice.reasons.push("worker_bound_to_other_lease".into());
            }
        }
        let query = SelectionQuery {
            source_ip: None,
            ..query.clone()
        };
        let (mut decision, upstream) = selector.decide(choices, &query, commit);
        if commit
            && !bound
            && let Some(old) = state.bindings.remove(&worker)
        {
            old.cancel.cancel();
        }
        let Some(node) = upstream else {
            return (decision, None, None);
        };
        let deadline = node.deadline.expect("worker choices require a live lease");
        decision.reason = if bound {
            "worker_session"
        } else {
            "worker_lease"
        }
        .into();
        decision.session_reused = bound;
        decision.session_remaining_secs = Some(deadline.saturating_duration_since(now).as_secs());
        let usage = commit.then(|| {
            let host = host_key(&node);
            let cancel = state
                .bindings
                .entry(worker)
                .or_insert_with(|| Binding {
                    node: node.clone(),
                    host: host.clone(),
                    deadline,
                    cancel: CancellationToken::new(),
                })
                .cancel
                .clone();
            let (_, count) = state.active.entry(host.clone()).or_insert((worker, 0));
            *count += 1;
            WorkerUse {
                leases: self.clone(),
                host,
                deadline,
                cancel,
            }
        });
        (decision, Some(node), usage)
    }
}
