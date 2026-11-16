use crate::{BoxIo, ProxyError, pool::FailedLease, target::Target, tls};
use base64::Engine;
use hps_config::{ProxyConfig, ProxyProtocol, UpstreamConfig};
use hps_domain::ProbePhase;
use http::HeaderValue;
use sha2::{Digest, Sha256};
use std::{
    sync::{Arc, atomic::Ordering},
    time::{Duration, SystemTime},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};
use tokio_rustls::{
    TlsConnector,
    rustls::{ClientConfig, pki_types::ServerName},
};
mod datagram;
mod workers;
pub use datagram::DatagramConnection;

#[derive(Clone)]
pub(crate) struct Upstream {
    pub(crate) config: UpstreamConfig,
    pub(crate) identity: String,
    tls: Option<Arc<ClientConfig>>,
    pub(crate) source: Option<(String, String)>,
    pub(crate) deadline: Option<std::time::Instant>,
    pub(crate) minimum_lifetime: u64,
    pub(crate) location: Option<hps_domain::NodeLocation>,
}
impl Upstream {
    pub(crate) fn lease_id(&self) -> Option<i64> {
        self.config.id.strip_prefix("lease:")?.parse().ok()
    }
    fn lease(&self) -> Option<FailedLease> {
        let (provider_id, fingerprint) = self.source.as_ref()?;
        Some(FailedLease {
            id: self.lease_id()?,
            provider_id: provider_id.clone(),
            fingerprint: fingerprint.clone(),
            identity: self.identity.clone(),
        })
    }
    pub(crate) fn prepare(config: UpstreamConfig) -> Result<Self, ProxyError> {
        let (tls, ca_fingerprint) = if config.protocol == ProxyProtocol::Https {
            let (tls, fp) = tls::client_with_fingerprint(&config)?;
            (Some(tls), fp)
        } else {
            (None, None)
        };
        let mut canonical = config.clone();
        canonical.id.clear();
        canonical.enabled = true;
        canonical.expires_at_unix = None;
        let mut hash = Sha256::new();
        hash.update(serde_json::to_vec(&canonical).map_err(|_| ProxyError::TlsConfig)?);
        if let Some(fp) = ca_fingerprint {
            hash.update(fp.as_bytes());
        }
        let identity = format!("{:x}", hash.finalize());
        let instant = std::time::Instant::now();
        let deadline = config.expires_at_unix.map(|expiry| {
            let remaining = std::time::UNIX_EPOCH
                .checked_add(Duration::from_secs(expiry))
                .and_then(|date| date.duration_since(SystemTime::now()).ok())
                .unwrap_or(Duration::ZERO);
            instant.checked_add(remaining).unwrap_or(instant)
        });
        Ok(Self {
            config,
            identity,
            tls,
            source: None,
            deadline,
            minimum_lifetime: 0,
            location: None,
        })
    }
}
pub struct Dialer {
    upstreams: Vec<Arc<Upstream>>,
    pub(crate) worker_leases: Arc<workers::WorkerLeases>,
    pub(crate) pool: Arc<crate::pool::DynamicPool>,
    pub(crate) subscription_pool: std::sync::OnceLock<Arc<Vec<Arc<Upstream>>>>,
    pub(crate) demand: Arc<crate::demand::Demand>,
    pub(crate) health: Arc<crate::health::HealthRegistry>,
    pub(crate) nodes: Arc<crate::nodes::NodeRegistry>,
    policy: std::sync::RwLock<crate::health::HealthPolicy>,
    sources: std::sync::RwLock<std::collections::HashMap<String, String>>,
    source_protocols: std::sync::RwLock<std::collections::HashMap<String, ProxyProtocol>>,
    source_lifetimes: std::sync::RwLock<std::collections::HashMap<String, u64>>,
    kuaidaili_sources: std::sync::RwLock<std::collections::HashSet<String>>,
    auto_refill_sources: std::sync::RwLock<std::collections::HashSet<String>>,
    refill_fingerprint: String,
    selector: crate::selection::Selector,
    router: crate::routing::Router,
    revision: std::sync::atomic::AtomicI64,
    inbound_protocols: std::collections::HashMap<String, String>,
    worker_affinity_inbounds: std::collections::HashSet<String>,
    timeout: Duration,
    min_lifetime: u64,
    max_header: usize,
    resolver: std::sync::RwLock<Option<Arc<dyn hps_net::NameResolver>>>,
    capabilities: crate::routing::RoutingCapabilities,
}
#[derive(Debug)]
pub struct DialFailure {
    pub error: ProxyError,
    pub phase: ProbePhase,
    pub endpoint_reachable: bool,
}
struct Progress {
    phase: std::sync::Mutex<ProbePhase>,
    endpoint: std::sync::atomic::AtomicBool,
}
impl Progress {
    fn new() -> Self {
        Self {
            phase: std::sync::Mutex::new(ProbePhase::EndpointConnect),
            endpoint: std::sync::atomic::AtomicBool::new(false),
        }
    }
    fn stage(&self, phase: ProbePhase) {
        *self.phase.lock().unwrap() = phase;
    }
    fn failure(&self, error: ProxyError) -> DialFailure {
        DialFailure {
            error,
            phase: *self.phase.lock().unwrap(),
            endpoint_reachable: self.endpoint.load(Ordering::Relaxed),
        }
    }
}
#[derive(Clone)]
pub struct ProbePlan {
    dialer: Arc<Dialer>,
    upstream: Arc<Upstream>,
}
impl ProbePlan {
    pub fn config(&self) -> &UpstreamConfig {
        &self.upstream.config
    }
    pub fn identity(&self) -> &str {
        &self.upstream.identity
    }
    pub fn provider_id(&self) -> Option<&str> {
        self.upstream.source.as_ref().map(|(id, _)| id.as_str())
    }
    pub fn endpoint_location(&self) -> Option<&hps_domain::NodeLocation> {
        self.upstream.location.as_ref()
    }
    pub fn minimum_lifetime(&self) -> u64 {
        self.dialer.minimum_lifetime(&self.upstream)
    }
    pub fn remaining(&self) -> Option<Duration> {
        remaining(&self.upstream)
    }
    pub fn operation(&self) -> hps_domain::NodeControl {
        self.dialer.nodes.control(&self.upstream.config.id)
    }
    pub fn eligible(&self) -> bool {
        self.config().enabled
            && self.operation().state.blocking_reason().is_none()
            && self
                .remaining()
                .is_none_or(|remaining| remaining > Duration::from_secs(self.minimum_lifetime()))
            && !self.dialer.pool.is_failed(&self.upstream)
            && (self.upstream.lease_id().is_some()
                || self.dialer.health_usable(self.identity(), None))
    }
    /// Bypasses selection/health and production demand, preserving prepared trust roots.
    pub async fn connect(
        &self,
        target: &Target,
        http_forward: bool,
    ) -> Result<Connected, DialFailure> {
        self.connect_until(
            target,
            http_forward,
            tokio::time::Instant::now() + self.dialer.timeout,
        )
        .await
    }
    pub async fn connect_until(
        &self,
        target: &Target,
        http_forward: bool,
        deadline: tokio::time::Instant,
    ) -> Result<Connected, DialFailure> {
        let progress = Progress::new();
        let deadline = deadline.min(tokio::time::Instant::now() + self.dialer.timeout);
        tokio::time::timeout_at(
            deadline,
            self.dialer
                .connect_selected(&self.upstream, target, http_forward, &progress),
        )
        .await
        .map_err(|_| progress.failure(ProxyError::Timeout))?
        .map_err(|e| progress.failure(e))
    }
}
fn remaining(upstream: &Upstream) -> Option<Duration> {
    let wall = upstream.config.expires_at_unix.map(|expiry| {
        std::time::UNIX_EPOCH
            .checked_add(Duration::from_secs(expiry))
            .and_then(|date| date.duration_since(SystemTime::now()).ok())
            .unwrap_or(Duration::ZERO)
    });
    match (wall, upstream.deadline) {
        (Some(wall), Some(deadline)) => {
            Some(wall.min(deadline.saturating_duration_since(std::time::Instant::now())))
        }
        (wall, None) => wall,
        (None, Some(deadline)) => {
            Some(deadline.saturating_duration_since(std::time::Instant::now()))
        }
    }
}
pub struct Connected {
    pub io: BoxIo,
    pub upstream_id: String,
    pub identity: String,
    pub absolute_form: bool,
    pub proxy_authorization: Option<HeaderValue>,
    pub routing: Option<hps_domain::RouteDecision>,
    pub observation: Option<crate::connections::ConnectionGuard>,
    pub(crate) lease: Option<FailedLease>,
}

#[derive(Default)]
pub(crate) struct LeaseRetry {
    failed: Option<FailedLease>,
    retried: bool,
    worker: Option<workers::WorkerKey>,
    worker_use: Option<workers::WorkerUse>,
}
impl LeaseRetry {
    pub(crate) fn for_worker(worker: Option<[u8; 32]>) -> Self {
        Self {
            worker,
            ..Default::default()
        }
    }
    pub(crate) fn worker_lifetime(
        &self,
    ) -> Option<(std::time::Instant, &tokio_util::sync::CancellationToken)> {
        self.worker_use
            .as_ref()
            .map(|usage| (usage.deadline, &usage.cancel))
    }
    pub fn can_retry(&self) -> bool {
        self.failed.is_some() && !self.retried
    }
    fn excluded_identity(&self) -> Option<&str> {
        self.failed
            .as_ref()
            .filter(|_| self.retried)
            .map(|lease| lease.identity.as_str())
    }
}
impl Dialer {
    pub(crate) fn preserve_static_deadlines(&mut self, previous: &Self) {
        let deadlines = previous
            .upstreams
            .iter()
            .map(|up| {
                (
                    (
                        up.config.id.clone(),
                        up.identity.clone(),
                        up.config.expires_at_unix,
                    ),
                    up.deadline,
                )
            })
            .collect::<std::collections::HashMap<_, _>>();
        for up in &mut self.upstreams {
            if let Some(Some(old)) = deadlines.get(&(
                up.config.id.clone(),
                up.identity.clone(),
                up.config.expires_at_unix,
            )) && let Some(up) = Arc::get_mut(up)
            {
                up.deadline = up.deadline.map(|current| current.min(*old));
            }
        }
    }
    pub fn new(config: &ProxyConfig) -> Result<Self, ProxyError> {
        Self::with_routing_capabilities(config, crate::routing::RoutingCapabilities::default())
    }
    pub fn for_datagrams(config: &ProxyConfig) -> Result<Self, ProxyError> {
        Self::with_routing_capabilities(
            config,
            crate::routing::RoutingCapabilities {
                local_process: false,
                udp: true,
            },
        )
    }
    pub(crate) fn with_routing_capabilities(
        config: &ProxyConfig,
        capabilities: crate::routing::RoutingCapabilities,
    ) -> Result<Self, ProxyError> {
        let mut scope = Sha256::new();
        scope.update(
            serde_json::to_vec(&(&config.selection, &config.routing, &config.inbounds))
                .map_err(|_| ProxyError::RuleConfiguration)?,
        );
        let refill_fingerprint = format!("{:x}", scope.finalize());
        let router = crate::routing::Router::compile(config, capabilities)?;
        let upstreams = config
            .upstreams
            .iter()
            .map(|config| Upstream::prepare(config.clone()).map(Arc::new))
            .collect::<Result<_, ProxyError>>()?;
        Ok(Self {
            upstreams,
            worker_leases: Default::default(),
            pool: Arc::new(crate::pool::DynamicPool::default()),
            subscription_pool: Default::default(),
            demand: Arc::new(crate::demand::Demand::default()),
            health: Arc::new(crate::health::HealthRegistry::default()),
            nodes: Arc::new(crate::nodes::NodeRegistry::default()),
            policy: Default::default(),
            sources: std::sync::RwLock::new(std::collections::HashMap::new()),
            source_protocols: Default::default(),
            source_lifetimes: Default::default(),
            kuaidaili_sources: Default::default(),
            auto_refill_sources: Default::default(),
            refill_fingerprint,
            selector: crate::selection::Selector::new(config.selection.clone()),
            router,
            revision: Default::default(),
            inbound_protocols: config
                .inbounds
                .iter()
                .map(|i| (i.id.clone(), format!("{:?}", i.protocol).to_lowercase()))
                .collect(),
            worker_affinity_inbounds: config
                .inbounds
                .iter()
                .filter(|i| i.worker_affinity)
                .map(|i| i.id.clone())
                .collect(),
            timeout: Duration::from_millis(config.limits.connect_timeout_ms),
            min_lifetime: config.limits.min_remaining_lifetime_secs,
            max_header: config.limits.max_header_bytes,
            resolver: Default::default(),
            capabilities,
        })
    }
    pub(crate) fn set_source_lifetimes(&self, values: std::collections::HashMap<String, u64>) {
        *self.source_lifetimes.write().unwrap() = values;
    }
    pub(crate) fn configure_provider_failover(
        &self,
        kuaidaili: std::collections::HashSet<String>,
        auto_refill: std::collections::HashSet<String>,
    ) {
        *self.kuaidaili_sources.write().unwrap() = kuaidaili;
        *self.auto_refill_sources.write().unwrap() = auto_refill;
    }
    fn kuaidaili_failure(&self, lease: &FailedLease, status: u16) -> bool {
        matches!(status, 453 | 454 | 460 | 515..=517)
            && self
                .kuaidaili_sources
                .read()
                .unwrap()
                .contains(&lease.provider_id)
    }
    pub(crate) fn report_http_failure(
        &self,
        lease: Option<&FailedLease>,
        status: Option<u16>,
        retry: &mut LeaseRetry,
    ) -> bool {
        lease.is_some_and(|lease| {
            status.is_none_or(|code| code == 407 || self.kuaidaili_failure(lease, code))
                && self.report_lease_failure(lease, retry)
        })
    }
    fn report_lease_failure(&self, lease: &FailedLease, retry: &mut LeaseRetry) -> bool {
        if !self.pool.report_failure(lease) {
            return false;
        }
        self.worker_leases.invalidate(lease);
        if !retry.retried {
            retry.failed = Some(lease.clone());
        }
        true
    }
    fn minimum_lifetime(&self, upstream: &Upstream) -> u64 {
        let configured = upstream
            .source
            .as_ref()
            .and_then(|(id, _)| self.source_lifetimes.read().unwrap().get(id).copied());
        self.min_lifetime
            .max(configured.unwrap_or(upstream.minimum_lifetime))
    }
    pub fn probe_plans(self: &Arc<Self>) -> Vec<ProbePlan> {
        let dynamic = self.pool.snapshot();
        let subscriptions = self.subscription_pool.get().cloned().unwrap_or_default();
        self.upstreams
            .iter()
            .chain(dynamic.iter())
            .chain(subscriptions.iter())
            .filter(|upstream| {
                upstream
                    .source
                    .as_ref()
                    .is_none_or(|(id, fp)| self.sources.read().unwrap().get(id) == Some(fp))
            })
            .map(|upstream| ProbePlan {
                dialer: self.clone(),
                upstream: upstream.clone(),
            })
            .collect()
    }
    pub fn configure_health(&self, policy: crate::health::HealthPolicy) {
        *self.policy.write().unwrap() = policy;
    }
    pub fn configure_resolver(&self, resolver: Option<Arc<dyn hps_net::NameResolver>>) {
        *self.resolver.write().unwrap() = resolver;
    }
    pub fn health_usable(&self, identity: &str, family: Option<hps_domain::IpFamily>) -> bool {
        self.health
            .usable(identity, &self.policy.read().unwrap(), family)
    }
    pub fn traffic_feedback(
        &self,
        node_id: &str,
        identity: &str,
        phase: ProbePhase,
        code: &str,
        global: bool,
    ) {
        if identity.is_empty() {
            return;
        }
        self.health.traffic(
            node_id,
            identity,
            phase,
            code,
            global,
            self.policy.read().unwrap().traffic_failure_threshold,
        );
    }
    pub(crate) fn prepared_static_fingerprint(&self) -> String {
        let mut hash = Sha256::new();
        for upstream in &self.upstreams {
            hash.update(upstream.identity.as_bytes());
        }
        format!("{:x}", hash.finalize())
    }
    pub fn set_sources(&self, sources: std::collections::HashMap<String, String>) {
        *self.sources.write().unwrap() = sources;
    }
    pub fn set_source_protocols(
        &self,
        protocols: std::collections::HashMap<String, ProxyProtocol>,
    ) {
        *self.source_protocols.write().unwrap() = protocols;
    }
    pub fn source_demand(&self, id: &str, inbound: &str) -> (bool, Option<Duration>) {
        self.sources
            .read()
            .unwrap()
            .get(id)
            .map_or((false, None), |fp| {
                self.demand
                    .source(id, &format!("{fp}:{}:{inbound}", self.refill_fingerprint))
            })
    }
    pub fn eligible_count(&self) -> usize {
        self.selection(&hps_domain::SelectionQuery::default())
            .eligible
    }
    pub fn group_last_choices(&self) -> std::collections::HashMap<String, String> {
        self.selector.last()
    }
    pub(crate) fn retire_selection(&self) {
        self.selector.retire();
    }
    pub(crate) fn set_revision(&self, revision: i64) {
        self.revision.store(revision, Ordering::Release);
    }
    pub fn routing_context(
        &self,
        target: &Target,
        context: &hps_domain::SelectionQuery,
    ) -> hps_domain::RoutingContext {
        let observed = target
            .host
            .parse()
            .ok()
            .and_then(|ip| {
                self.resolver
                    .read()
                    .unwrap()
                    .as_ref()
                    .map(|r| r.observed_domains(ip))
            })
            .unwrap_or_default();
        hps_domain::RoutingContext {
            destination_host: target.host.clone(),
            destination_port: target.port,
            transport: context.transport,
            source_ip: context.source_ip,
            source_port: context.source_port,
            inbound: context.inbound.clone(),
            inbound_protocol: context
                .inbound
                .as_ref()
                .and_then(|id| self.inbound_protocols.get(id))
                .cloned(),
            observed_domains: observed,
            origin: hps_domain::FlowOrigin::Explicit,
            process: None,
        }
    }
    pub fn simulate_route(
        &self,
        context: &hps_domain::RoutingContext,
        revision: i64,
    ) -> hps_domain::RouteSimulation {
        let decision = self.router.evaluate(context, revision, true);
        let mut query = hps_domain::SelectionQuery {
            inbound: context.inbound.clone(),
            source_ip: context.source_ip,
            source_port: context.source_port,
            destination_host: Some(context.destination_host.clone()),
            destination_port: Some(context.destination_port),
            transport: context.transport,
            ..Default::default()
        };
        let selection = match &decision.action {
            hps_domain::RouteAction::Default => Some(self.selection(&query)),
            hps_domain::RouteAction::Node { id } => {
                query.node = Some(id.clone());
                Some(self.selection(&query))
            }
            hps_domain::RouteAction::Group { id } => {
                query.group = Some(id.clone());
                Some(self.selection(&query))
            }
            _ => None,
        };
        let health_evaluated_at_unix = selection.as_ref().map(|_| crate::routing::unix_now());
        let worker_affinity = self.worker_affinity(context.inbound.as_deref());
        let supported =
            context.transport == hps_domain::SelectionTransport::Tcp || self.capabilities.udp;
        let worker_supported = !worker_affinity
            || (context.transport == hps_domain::SelectionTransport::Tcp
                && decision.action != hps_domain::RouteAction::Direct);
        hps_domain::RouteSimulation {
            action_supported: (supported && worker_supported) || decision.action == hps_domain::RouteAction::Reject,
            decision,
            selection,
            health_evaluated_at_unix,
            notes: vec!["Simulation reads current health and leases without network, demand or session mutations".into()],
        }
    }
    pub fn can_forward(&self, inbound: &str, protocol: &str) -> bool {
        self.can_forward_transport(inbound, protocol, hps_domain::SelectionTransport::Tcp)
    }
    pub fn can_forward_transport(
        &self,
        inbound: &str,
        protocol: &str,
        transport: hps_domain::SelectionTransport,
    ) -> bool {
        let worker_affinity = self.worker_affinity(Some(inbound));
        if worker_affinity && transport != hps_domain::SelectionTransport::Tcp {
            return false;
        }
        self.router
            .potential_actions(inbound, protocol, transport)
            .iter()
            .any(|action| {
                let mut query = hps_domain::SelectionQuery {
                    inbound: (!inbound.is_empty()).then(|| inbound.into()),
                    transport,
                    ..Default::default()
                };
                match action {
                    hps_domain::RouteAction::Reject => false,
                    hps_domain::RouteAction::Direct => !worker_affinity,
                    hps_domain::RouteAction::Node { id } => {
                        query.node = Some(id.clone());
                        self.selection(&query).eligible > 0
                    }
                    hps_domain::RouteAction::Group { id } => {
                        query.group = Some(id.clone());
                        self.selection(&query).eligible > 0
                    }
                    hps_domain::RouteAction::Default => self.selection(&query).eligible > 0,
                }
            })
    }
    fn worker_affinity(&self, inbound: Option<&str>) -> bool {
        inbound.is_some_and(|id| self.worker_affinity_inbounds.contains(id))
    }
    pub fn selection(&self, query: &hps_domain::SelectionQuery) -> hps_domain::SelectionDecision {
        self.select(query, false, &LeaseRetry::default()).0
    }
    fn select(
        &self,
        query: &hps_domain::SelectionQuery,
        commit: bool,
        retry: &LeaseRetry,
    ) -> workers::Selection {
        let dynamic = self.pool.snapshot();
        let subscriptions = self.subscription_pool.get().cloned().unwrap_or_default();
        let family = query
            .destination_host
            .as_ref()
            .and_then(|host| host.parse::<std::net::IpAddr>().ok())
            .map(|ip| {
                if ip.is_ipv4() {
                    hps_domain::IpFamily::Ipv4
                } else {
                    hps_domain::IpFamily::Ipv6
                }
            });
        let policy = self.policy.read().unwrap().clone();
        let worker_affinity =
            retry.worker.is_some() || self.worker_affinity(query.inbound.as_deref());
        let choices = self
            .upstreams
            .iter()
            .chain(dynamic.iter())
            .chain(subscriptions.iter())
            .map(|upstream| {
                let sampled = std::time::Instant::now();
                let remaining = remaining(upstream);
                let mut reasons = vec![];
                if !upstream.config.enabled {
                    reasons.push("disabled".into());
                }
                if worker_affinity
                    && (upstream.lease_id().is_none()
                        || upstream.deadline.is_none()
                        || query.transport != hps_domain::SelectionTransport::Tcp)
                {
                    reasons.push("worker_requires_live_lease".into());
                }
                if let Some(reason) = self.nodes.blocking_reason(&upstream.config.id) {
                    reasons.push(reason.into());
                }
                if self.pool.is_failed(upstream)
                    || retry.excluded_identity() == Some(upstream.identity.as_str())
                {
                    reasons.push("failed_lease".into());
                }
                if upstream
                    .source
                    .as_ref()
                    .is_some_and(|(id, fp)| self.sources.read().unwrap().get(id) != Some(fp))
                {
                    reasons.push("source_reconfigured".into());
                }
                let minimum = self.minimum_lifetime(upstream);
                if let Some(time) = remaining
                    && time <= Duration::from_secs(minimum)
                {
                    reasons.push(
                        if time.is_zero() {
                            "expired"
                        } else {
                            "insufficient_lifetime"
                        }
                        .into(),
                    );
                }
                if upstream.lease_id().is_none()
                    && !self.health.usable(&upstream.identity, &policy, family)
                {
                    reasons.push("health_unavailable".into());
                }
                crate::selection::Choice {
                    upstream: upstream.clone(),
                    reasons,
                    remaining,
                    minimum_lifetime: minimum,
                    sampled,
                    latency: self.health.latency(&upstream.identity, &policy, family),
                }
            })
            .collect();
        if let Some(worker) = retry.worker {
            self.worker_leases
                .select(worker, &self.selector, choices, query, commit)
        } else {
            let (decision, upstream) = self.selector.decide(choices, query, commit);
            (decision, upstream, None)
        }
    }
    /// A failed supplier lease can be replaced before any business data is sent.
    pub async fn connect(
        &self,
        target: &Target,
        http_forward: bool,
    ) -> Result<Connected, ProxyError> {
        self.connect_context(target, http_forward, &hps_domain::SelectionQuery::default())
            .await
    }
    pub async fn connect_context(
        &self,
        target: &Target,
        http_forward: bool,
        context: &hps_domain::SelectionQuery,
    ) -> Result<Connected, ProxyError> {
        self.connect_routed(target, http_forward, &self.routing_context(target, context))
            .await
    }
    pub async fn connect_routed(
        &self,
        target: &Target,
        http_forward: bool,
        context: &hps_domain::RoutingContext,
    ) -> Result<Connected, ProxyError> {
        self.connect_with_retry(target, http_forward, context, &mut LeaseRetry::default())
            .await
    }
    pub(crate) async fn connect_with_retry(
        &self,
        target: &Target,
        http_forward: bool,
        context: &hps_domain::RoutingContext,
        retry: &mut LeaseRetry,
    ) -> Result<Connected, ProxyError> {
        if context.destination_host != target.host || context.destination_port != target.port {
            return Err(ProxyError::InvalidTarget);
        }
        let decision = self
            .router
            .evaluate(context, self.revision.load(Ordering::Acquire), false);
        let mut first_error = None;
        if retry.failed.is_none() {
            match self
                .connect_once(target, http_forward, context, &decision, retry)
                .await
            {
                Ok(result) => return Ok(result),
                Err(error) if retry.failed.is_none() => return Err(error),
                Err(error) => first_error = Some(error),
            }
        }
        retry.retried = true;
        let query = Self::route_query(target, context, &decision);
        let sources = self.refill_sources(&query);
        let can_refill = {
            let enabled = self.auto_refill_sources.read().unwrap();
            sources.iter().any(|(id, _)| enabled.contains(id))
        };
        let _demand = self.demand.begin(sources);
        let mut pool_changes = self.pool.changes();
        let available = async {
            loop {
                if self.select(&query, false, retry).1.is_some() {
                    return true;
                }
                if !can_refill || pool_changes.changed().await.is_err() {
                    return false;
                }
            }
        };
        if !tokio::time::timeout(self.timeout.min(Duration::from_secs(5)), available)
            .await
            .unwrap_or(false)
        {
            return Err(first_error.unwrap_or(ProxyError::NoUpstream));
        }
        self.connect_once(target, http_forward, context, &decision, retry)
            .await
    }
    async fn connect_once(
        &self,
        target: &Target,
        http_forward: bool,
        context: &hps_domain::RoutingContext,
        decision: &hps_domain::RouteDecision,
        retry: &mut LeaseRetry,
    ) -> Result<Connected, ProxyError> {
        let observation = self
            .nodes
            .observe(context.clone(), decision.clone())
            .ok_or(ProxyError::LocalResource)?;
        let cancelled = observation.cancellation();
        let outcome = tokio::select! {biased;
            _=cancelled.cancelled()=>Err(ProxyError::Disconnected),
            result=self.connect_decided(target,http_forward,context,decision,&observation,retry)=>result,
        };
        match outcome {
            Ok(mut connected) => {
                observation.open();
                connected.io = observation.wrap(connected.io);
                connected.observation = Some(observation);
                Ok(connected)
            }
            Err(error) => {
                self.record_connection_error(&observation, &error);
                Err(error)
            }
        }
    }
    fn record_connection_error(
        &self,
        observation: &crate::connections::ConnectionGuard,
        error: &ProxyError,
    ) {
        let (phase, code, rejected) = match error {
            ProxyError::Rejected => ("routing", "rule_rejected", true),
            ProxyError::NoUpstream => ("admission", "no_eligible_upstream", false),
            ProxyError::UnsupportedRule => ("routing", "unsupported_transport", false),
            ProxyError::Disconnected => ("dialing", "connection_disconnected", false),
            ProxyError::LocalResource => ("local", "local_resource_exhausted", false),
            ProxyError::Dns => ("dns", "endpoint_dns_failed", false),
            ProxyError::Endpoint => ("endpoint_connect", "endpoint_connect_failed", false),
            ProxyError::UpstreamTls => ("upstream_tls", "upstream_tls_failed", false),
            ProxyError::Authentication => {
                ("authentication", "upstream_authentication_failed", false)
            }
            ProxyError::TargetConnect => ("target_connect", "target_connect_failed", false),
            ProxyError::Timeout => ("dialing", "connect_timeout", false),
            ProxyError::Policy(_) => ("target_connect", "upstream_target_policy", false),
            _ => ("dialing", "proxy_handshake_failed", false),
        };
        observation.fail_unless_recorded(phase, code, rejected);
    }
    async fn connect_decided(
        &self,
        target: &Target,
        http_forward: bool,
        context: &hps_domain::RoutingContext,
        decision: &hps_domain::RouteDecision,
        observation: &crate::connections::ConnectionGuard,
        retry: &mut LeaseRetry,
    ) -> Result<Connected, ProxyError> {
        if decision.action == hps_domain::RouteAction::Reject {
            return Err(ProxyError::Rejected);
        }
        if context.transport != hps_domain::SelectionTransport::Tcp {
            return Err(ProxyError::UnsupportedRule);
        }
        if decision.action == hps_domain::RouteAction::Direct {
            if retry.worker.is_some() {
                return Err(ProxyError::Rejected);
            }
            return self.connect_direct(target, decision.clone()).await;
        }
        let (upstream, demand, worker_use) =
            self.admit_route_with_retry(target, context, decision, observation, retry)?;
        let progress = Progress::new();
        let outcome = tokio::time::timeout(
            self.timeout,
            self.connect_selected(&upstream, target, http_forward, &progress),
        )
        .await
        .unwrap_or(Err(ProxyError::Timeout));
        if let Err(error) = &outcome {
            self.record_attempt_failure(&upstream, &progress, error);
            if let Some(lease) = upstream.lease()
                && self.should_retire_lease(&lease, &progress, error)
            {
                self.report_lease_failure(&lease, retry);
            }
        }
        if let Ok(connected) = &outcome {
            retry.worker_use = worker_use;
            self.traffic_feedback(
                &connected.upstream_id,
                &connected.identity,
                if connected.absolute_form {
                    ProbePhase::EndpointConnect
                } else {
                    ProbePhase::ProxyTunnel
                },
                if connected.absolute_form {
                    "endpoint_connected"
                } else {
                    "tunnel_established"
                },
                false,
            );
        }
        outcome.map(|mut connected| {
            connected.io = demand.wrap(connected.io);
            connected.routing = Some(decision.clone());
            connected
        })
    }
    fn should_retire_lease(
        &self,
        lease: &FailedLease,
        progress: &Progress,
        error: &ProxyError,
    ) -> bool {
        match error {
            ProxyError::Endpoint
            | ProxyError::UpstreamTls
            | ProxyError::Authentication
            | ProxyError::Upstream => true,
            ProxyError::Policy(code) => {
                matches!(code, 502..=504) || self.kuaidaili_failure(lease, *code)
            }
            ProxyError::Timeout => *progress.phase.lock().unwrap() != ProbePhase::Local,
            ProxyError::Io(error) => matches!(
                error.kind(),
                std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
            ),
            _ => false,
        }
    }
    fn record_attempt_failure(&self, upstream: &Upstream, progress: &Progress, error: &ProxyError) {
        let phase = *progress.phase.lock().unwrap();
        let (code, global) = match error {
            ProxyError::LocalResource => ("local_resource_exhausted", false),
            ProxyError::Endpoint => ("endpoint_connect_failed", true),
            ProxyError::Dns => ("endpoint_dns_failed", false),
            ProxyError::UpstreamTls => ("upstream_tls_failed", true),
            ProxyError::Authentication => ("upstream_authentication_failed", true),
            ProxyError::Timeout => (
                "proxy_handshake_timeout",
                matches!(
                    phase,
                    ProbePhase::EndpointConnect
                        | ProbePhase::UpstreamTls
                        | ProbePhase::Authentication
                ),
            ),
            ProxyError::Policy(_) => ("proxy_target_policy", false),
            ProxyError::TargetConnect => ("proxy_target_connect_failed", false),
            _ => ("proxy_protocol_failed", false),
        };
        self.traffic_feedback(&upstream.config.id, &upstream.identity, phase, code, global);
    }
    fn admit_route(
        &self,
        target: &Target,
        context: &hps_domain::RoutingContext,
        decision: &hps_domain::RouteDecision,
        observation: &crate::connections::ConnectionGuard,
    ) -> Result<(Arc<Upstream>, crate::demand::DemandGuard), ProxyError> {
        self.admit_route_with_retry(
            target,
            context,
            decision,
            observation,
            &LeaseRetry::default(),
        )
        .map(|(upstream, demand, _)| (upstream, demand))
    }
    fn route_query(
        target: &Target,
        context: &hps_domain::RoutingContext,
        decision: &hps_domain::RouteDecision,
    ) -> hps_domain::SelectionQuery {
        let mut query = hps_domain::SelectionQuery {
            inbound: context.inbound.clone(),
            source_ip: context.source_ip,
            source_port: context.source_port,
            destination_host: Some(target.host.clone()),
            destination_port: Some(target.port),
            transport: context.transport,
            ..Default::default()
        };
        match &decision.action {
            hps_domain::RouteAction::Node { id } => query.node = Some(id.clone()),
            hps_domain::RouteAction::Group { id } => query.group = Some(id.clone()),
            _ => {}
        }
        query
    }
    fn refill_sources(&self, query: &hps_domain::SelectionQuery) -> Vec<(String, String)> {
        let sources = self.sources.read().unwrap();
        let protocols = self.source_protocols.read().unwrap();
        sources
            .iter()
            .filter(|(id, _)| {
                self.selector
                    .allows_refill(query, id, protocols.get(*id).copied())
            })
            .map(|(id, fp)| {
                (
                    id.clone(),
                    format!(
                        "{fp}:{}:{}",
                        self.refill_fingerprint,
                        query.inbound.as_deref().unwrap_or("@unbound")
                    ),
                )
            })
            .collect()
    }
    fn admit_route_with_retry(
        &self,
        target: &Target,
        context: &hps_domain::RoutingContext,
        decision: &hps_domain::RouteDecision,
        observation: &crate::connections::ConnectionGuard,
        retry: &LeaseRetry,
    ) -> Result<
        (
            Arc<Upstream>,
            crate::demand::DemandGuard,
            Option<workers::WorkerUse>,
        ),
        ProxyError,
    > {
        let query = Self::route_query(target, context, decision);
        let demand = self.demand.begin(self.refill_sources(&query));
        let (selection, upstream, worker_use) = self.select(&query, true, retry);
        let reused_worker_lease = retry.worker.is_some() && selection.session_reused;
        observation.selection(&selection);
        let upstream = upstream.ok_or(ProxyError::NoUpstream)?;
        let minimum_lifetime = if reused_worker_lease {
            0
        } else {
            self.minimum_lifetime(&upstream)
        };
        if !observation.select(hps_domain::ConnectionChoice {
            node_id: upstream.config.id.clone(),
            provider_id: upstream.source.as_ref().map(|(id, _)| id.clone()),
            upstream_host: upstream.config.host.clone(),
            upstream_port: upstream.config.port,
            upstream_protocol: format!("{:?}", upstream.config.protocol).to_lowercase(),
            expires_at_unix: upstream.config.expires_at_unix,
            remaining_secs_at_admission: remaining(&upstream).map(|r| r.as_secs()),
            minimum_remaining_secs: minimum_lifetime,
        }) {
            observation.fail("admission", "node_admission_changed", false);
            return Err(ProxyError::NoUpstream);
        }
        if !self.pool.lease_is_current(&upstream)
            || remaining(&upstream).is_some_and(|r| r <= Duration::from_secs(minimum_lifetime))
            || (upstream.lease_id().is_none()
                && !self.health_usable(
                    &upstream.identity,
                    query
                        .destination_host
                        .as_ref()
                        .and_then(|h| h.parse::<std::net::IpAddr>().ok())
                        .map(|ip| {
                            if ip.is_ipv4() {
                                hps_domain::IpFamily::Ipv4
                            } else {
                                hps_domain::IpFamily::Ipv6
                            }
                        }),
                ))
        {
            observation.fail("admission", "node_no_longer_eligible", false);
            return Err(ProxyError::NoUpstream);
        }
        Ok((upstream, demand, worker_use))
    }
    async fn connect_direct(
        &self,
        target: &Target,
        decision: hps_domain::RouteDecision,
    ) -> Result<Connected, ProxyError> {
        let resolver = self.resolver.read().unwrap().clone();
        let tcp = tokio::time::timeout(self.timeout, async {
            let result = if target.host.parse::<std::net::IpAddr>().is_err()
                && let Some(resolver) = resolver
            {
                let addresses = resolver
                    .lookup(target.host.clone(), hps_net::ResolvePurpose::Business)
                    .await
                    .map_err(|_| ProxyError::Dns)?;
                if addresses.is_empty() {
                    return Err(ProxyError::Dns);
                }
                let addresses = addresses
                    .into_iter()
                    .map(|ip| std::net::SocketAddr::new(ip, target.port))
                    .collect::<Vec<_>>();
                TcpStream::connect(addresses.as_slice()).await
            } else {
                TcpStream::connect((target.host.as_str(), target.port)).await
            };
            result.map_err(|e| {
                if matches!(socket_error(e), ProxyError::LocalResource) {
                    ProxyError::LocalResource
                } else {
                    ProxyError::TargetConnect
                }
            })
        })
        .await
        .map_err(|_| ProxyError::Timeout)??;
        tcp.set_nodelay(true)?;
        Ok(Connected {
            io: Box::new(tcp),
            upstream_id: "@direct".into(),
            identity: String::new(),
            absolute_form: false,
            proxy_authorization: None,
            routing: Some(decision),
            observation: None,
            lease: None,
        })
    }

    async fn connect_endpoint(
        &self,
        upstream: &Upstream,
        progress: &Progress,
    ) -> Result<TcpStream, ProxyError> {
        let config = &upstream.config;
        let resolver = self.resolver.read().unwrap().clone();
        let tcp = if config.host.parse::<std::net::IpAddr>().is_err()
            && let Some(resolver) = resolver
        {
            progress.stage(ProbePhase::Local);
            let addresses = resolver
                .lookup(config.host.clone(), hps_net::ResolvePurpose::Bootstrap)
                .await
                .map_err(|_| ProxyError::Dns)?;
            let addresses = addresses
                .into_iter()
                .map(|ip| std::net::SocketAddr::new(ip, config.port))
                .collect::<Vec<_>>();
            progress.stage(ProbePhase::EndpointConnect);
            TcpStream::connect(addresses.as_slice())
                .await
                .map_err(socket_error)?
        } else {
            TcpStream::connect((config.host.as_str(), config.port))
                .await
                .map_err(socket_error)?
        };
        progress.endpoint.store(true, Ordering::Relaxed);
        tcp.set_nodelay(true)?;
        Ok(tcp)
    }
    async fn connect_selected(
        &self,
        upstream: &Upstream,
        target: &Target,
        http_forward: bool,
        progress: &Progress,
    ) -> Result<Connected, ProxyError> {
        let config = &upstream.config;
        let tcp = self.connect_endpoint(upstream, progress).await?;
        let mut io: BoxIo = if let Some(tls) = &upstream.tls {
            progress.stage(ProbePhase::UpstreamTls);
            let name = ServerName::try_from(
                config
                    .tls_server_name
                    .as_deref()
                    .unwrap_or(&config.host)
                    .to_owned(),
            )
            .map_err(|_| ProxyError::TlsConfig)?;
            Box::new(
                TlsConnector::from(tls.clone())
                    .connect(name, tcp)
                    .await
                    .map_err(|_| ProxyError::UpstreamTls)?,
            )
        } else {
            Box::new(tcp)
        };
        let mut auth = None;
        let absolute_form = http_forward && config.protocol != ProxyProtocol::Socks5;
        match config.protocol {
            ProxyProtocol::Http | ProxyProtocol::Https => {
                auth = config.credentials.as_ref().map(|c| {
                    let mut value = HeaderValue::from_str(&format!(
                        "Basic {}",
                        base64::engine::general_purpose::STANDARD
                            .encode(format!("{}:{}", c.username, c.password))
                    ))
                    .expect("base64 header");
                    value.set_sensitive(true);
                    value
                });
                if !absolute_form {
                    progress.stage(ProbePhase::ProxyTunnel);
                    let mut head = format!(
                        "CONNECT {} HTTP/1.1\r\nHost: {}\r\n",
                        target.authority(),
                        target.authority()
                    );
                    if let Some(auth) = &auth {
                        head.push_str("Proxy-Authorization: ");
                        head.push_str(auth.to_str().expect("base64 ASCII"));
                        head.push_str("\r\n");
                    }
                    head.push_str("\r\n");
                    io.write_all(head.as_bytes()).await?;
                    io.flush().await?;
                    let (head, stream) = read_head(io, self.max_header).await?;
                    let mut headers = [httparse::EMPTY_HEADER; 128];
                    let mut response = httparse::Response::new(&mut headers);
                    if !response.parse(&head).is_ok_and(|s| s.is_complete()) {
                        return Err(ProxyError::Upstream);
                    }
                    match response.code {
                        Some(200..=299) => {}
                        Some(407) => {
                            progress.stage(ProbePhase::Authentication);
                            return Err(ProxyError::Authentication);
                        }
                        Some(code) => return Err(ProxyError::Policy(code)),
                        None => return Err(ProxyError::Upstream),
                    }
                    io = stream;
                    auth = None;
                }
            }
            ProxyProtocol::Socks5 => {
                progress.stage(ProbePhase::Authentication);
                crate::socks_client::authenticate(&mut io, config.credentials.as_ref()).await?;
                progress.stage(ProbePhase::ProxyTunnel);
                let mut request = vec![5, 1, 0];
                request.extend(target.socks_bytes());
                io.write_all(&request).await?;
                io.flush().await?;
                let mut reply = [0; 4];
                io.read_exact(&mut reply).await?;
                if reply[0..3] != [5, 0, 0] {
                    return Err(ProxyError::TargetConnect);
                }
                let len = match reply[3] {
                    1 => 4,
                    4 => 16,
                    3 => io.read_u8().await? as usize,
                    _ => return Err(ProxyError::Upstream),
                };
                if len == 0 {
                    return Err(ProxyError::Upstream);
                }
                let mut bound = vec![0; len + 2];
                io.read_exact(&mut bound).await?;
            }
        }
        Ok(Connected {
            io,
            upstream_id: config.id.clone(),
            identity: upstream.identity.clone(),
            absolute_form,
            proxy_authorization: auth,
            routing: None,
            observation: None,
            lease: upstream.lease(),
        })
    }
}

pub(crate) async fn read_head(io: BoxIo, max: usize) -> Result<(Vec<u8>, BoxIo), ProxyError> {
    let mut io = BufReader::new(io);
    let mut head = Vec::new();
    while head.len() < max {
        head.push(io.read_u8().await?);
        if head.ends_with(b"\r\n\r\n") {
            return Ok((head, Box::new(io)));
        }
    }
    Err(ProxyError::Upstream)
}

fn socket_error(error: std::io::Error) -> ProxyError {
    #[cfg(unix)]
    if error.raw_os_error().is_some_and(|code| {
        [libc::EMFILE, libc::ENFILE, libc::ENOMEM, libc::ENOBUFS].contains(&code)
    }) {
        return ProxyError::LocalResource;
    }
    if error.kind() == std::io::ErrorKind::OutOfMemory {
        ProxyError::LocalResource
    } else {
        ProxyError::Endpoint
    }
}
#[cfg(all(test, unix))]
mod resource_tests {
    use super::*;
    #[test]
    fn unchanged_static_expiry_keeps_monotonic_deadline_across_generations() {
        let now = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let config=hps_config::DaemonConfig::from_toml(&format!("[[proxy.upstreams]]\nid='a'\nprotocol='http'\nhost='127.0.0.1'\nport=9\nexpires_at_unix={}\n",now+60)).unwrap();
        let mut old = Dialer::new(&config.proxy).unwrap();
        Arc::get_mut(&mut old.upstreams[0]).unwrap().deadline = Some(std::time::Instant::now());
        let mut next = Dialer::new(&config.proxy).unwrap();
        next.preserve_static_deadlines(&old);
        assert_eq!(next.eligible_count(), 0);
        let mut changed = config.proxy;
        changed.upstreams[0].expires_at_unix = Some(now + 120);
        let mut renewed = Dialer::new(&changed).unwrap();
        renewed.preserve_static_deadlines(&old);
        assert_eq!(renewed.eligible_count(), 1);
    }
    #[test]
    fn local_exhaustion_is_separate_from_remote_refusal() {
        for code in [libc::EMFILE, libc::ENFILE, libc::ENOMEM, libc::ENOBUFS] {
            assert!(matches!(
                socket_error(std::io::Error::from_raw_os_error(code)),
                ProxyError::LocalResource
            ));
        }
        assert!(matches!(
            socket_error(std::io::Error::from_raw_os_error(libc::ECONNREFUSED)),
            ProxyError::Endpoint
        ));
    }
}
