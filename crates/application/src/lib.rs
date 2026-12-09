mod alerts;
mod connections;
mod controller;
mod diagnostics;
mod dns;
mod dns_capture;
pub use dns::DnsOverview;
mod groups;
mod health;
mod ip2region;
pub use ip2region::bundled_version as bundled_ip2region_version;
mod node_import;
mod nodes;
mod observability;
mod providers;
mod rules;
mod subscriptions;
mod tasks;
mod transparent;
use arc_swap::ArcSwap;
use hps_config::DaemonConfig;
use hps_domain::{
    ConfigActivate, ConfigActivationResult, ConfigChange, ConfigDiagnostic, ConfigDraft,
    ConfigInput, ConfigRevision, ConfigValidation, ConfigWorkspace, InboundStatus,
};
use hps_engine::runtime::{Engine, EngineError};
use hps_storage::{StorageError, Store};
use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
};
pub use tasks::{RequestContext, current_request_id, with_request_context};

#[derive(Debug, thiserror::Error)]
pub enum ApplicationError {
    #[error("only retained read-only diagnostic jobs support this operation")]
    TaskControlUnsupported,
    #[error("task version changed; refresh its current state")]
    TaskVersion,
    #[error("diagnostic retry input expired; collect a new snapshot")]
    TaskRetryExpired,
    #[error("diagnostic source configuration changed; collect a new snapshot")]
    DiagnosticSourceChanged,
    #[error("diagnostic result is not complete or retained")]
    DiagnosticNotReady,
    #[error("invalid observation window; choose 60 to 3600 seconds")]
    ObservationInput,
    #[error("too many concurrent observation snapshots")]
    ObservationCapacity,
    #[error("invalid background task or event query")]
    TaskInput,
    #[error("background task observation instance changed; request a new snapshot")]
    TaskEpoch,
    #[error("background task is outside the retained history")]
    TaskUnavailable,
    #[error("background task {0} is already accepted; inspect its persistent result")]
    TaskExisting(i64),
    #[error("too many accepted background operations or event streams")]
    TaskCapacity,
    #[error(
        "work may have completed but its task result could not be persisted; inspect state before retrying"
    )]
    TaskPersistence,
    #[error("invalid connection query, snapshot identifier or disconnect scope")]
    ConnectionInput,
    #[error("too many concurrent connection observation operations")]
    ConnectionCapacity,
    #[error("connection observation instance changed; reload the current instance snapshot")]
    ConnectionEpoch,
    #[error("connection snapshot or disconnect preview expired; review a fresh snapshot")]
    ConnectionSnapshot,
    #[error("connection snapshot filters changed; request a new snapshot")]
    ConnectionFilters,
    #[error("connection is no longer in the bounded active or recent observation records")]
    ConnectionUnavailable,
    #[error(
        "disconnect scope exceeds 500 active records; narrow the filter or select explicit IDs"
    )]
    ConnectionScope,
    #[error("too many concurrent node inventory operations")]
    NodeCapacity,
    #[error("an ip2region database update is already in progress")]
    Ip2RegionBusy,
    #[error(transparent)]
    Ip2RegionUpdate(#[from] ip2region::UpdateError),
    #[error("node is still used by {0}")]
    NodeReferenced(String),
    #[error("rule not found")]
    RuleUnavailable,
    #[error(
        "candidate includes changed settings outside routing; save its rules against the current version or use the configuration workspace"
    )]
    RulesBase,
    #[error(
        "routing references a missing or expired lease node; disable or remove that rule, or select a group"
    )]
    RouteNodeUnavailable,
    #[error("too many concurrent rule diagnostics; wait for the current work to finish")]
    RuleDiagnosticsCapacity,
    #[error("group not found")]
    GroupUnavailable,
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Engine(#[from] EngineError),
    #[error("configuration is invalid; run validation for field diagnostics")]
    Invalid,
    #[error("too many draining generations; wait for proxy/DNS work to finish before activating")]
    GenerationBudget,
    #[error("runtime preparation could not finish")]
    Worker,
    #[error("provider not found or disabled")]
    ProviderUnavailable,
    #[error("maximum concurrent supplier fetches reached")]
    ExtractionCapacity,
    #[error("system clock is behind the running lease clock; correct it before extracting")]
    ClockRollback,
    #[error("provider operation failed: {0}")]
    Provider(#[from] hps_provider::FetchError),
    #[error("invalid provider configuration: {0}")]
    ProviderConfiguration(hps_config::ConfigError),
    #[error(transparent)]
    Dns(#[from] hps_dns::DnsError),
    #[error("Linux capture could not be prepared: {0}")]
    Capture(String),
}
#[derive(Default, Clone)]
pub struct StartupOverrides {
    pub listen: Option<SocketAddr>,
    pub instance_name: Option<String>,
    pub management_plaintext: bool,
}
impl StartupOverrides {
    fn apply(&self, config: &mut DaemonConfig) {
        if let Some(listen) = self.listen {
            config.management_listen = listen;
        }
        if let Some(name) = &self.instance_name {
            config.instance_name = name.clone();
        }
        if self.management_plaintext {
            config.management_tls = None;
        }
    }
    fn fields(&self) -> Vec<String> {
        let mut fields = vec![];
        if self.listen.is_some() {
            fields.push("management_listen".into());
        }
        if self.instance_name.is_some() {
            fields.push("instance_name".into());
        }
        if self.management_plaintext {
            fields.push("management_tls".into());
        }
        fields
    }
}
pub struct RuntimeSnapshot {
    pub revision: i64,
    pub config: DaemonConfig,
    pub engine: Arc<Engine>,
    pub management_tls: Option<hps_engine::tls::PreparedServer>,
    pub health_profiles: Vec<hps_health::PreparedProfile>,
    pub dns: hps_dns::Resolver,
    pub dns_server: Option<Arc<hps_dns::server::DnsServer>>,
    capture: Option<Arc<dns_capture::CaptureRuntime>>,
    transparent: Option<Arc<transparent::Controller>>,
    base_config: DaemonConfig,
}
pub struct Supervisor {
    store: Store,
    current: ArcSwap<RuntimeSnapshot>,
    operation: tokio::sync::Mutex<()>,
    retired: Mutex<Vec<Arc<Engine>>>,
    retired_dns: Mutex<Vec<hps_dns::Resolver>>,
    overrides: StartupOverrides,
    path_base: PathBuf,
    closed: std::sync::atomic::AtomicBool,
    pending_restart: Mutex<Option<(i64, Vec<String>)>>,
    provider_tasks: tokio_util::task::TaskTracker,
    provider_cancel: tokio_util::sync::CancellationToken,
    provider_slots: Arc<tokio::sync::Semaphore>,
    rule_diagnostics: Arc<tokio::sync::Semaphore>,
    node_operations: Arc<tokio::sync::Semaphore>,
    ip2region: Arc<ip2region::Ip2Region>,
    observations: connections::ConnectionRuntime,
    work_slots: Arc<tokio::sync::Semaphore>,
    event_stream_slots: Arc<tokio::sync::Semaphore>,
    work_registration: Mutex<()>,
    controller_started: std::sync::atomic::AtomicBool,
    health: health::HealthRuntime,
    observability: observability::ObservationRuntime,
    diagnostics: diagnostics::Runtime,
    alerts: alerts::Runtime,
}
impl Supervisor {
    pub async fn linux_diagnostics(
        &self,
    ) -> Result<hps_domain::LinuxDiagnostics, ApplicationError> {
        let topology = tokio::task::spawn_blocking(hps_platform::topology::topology)
            .await
            .map_err(|_| ApplicationError::Worker)?;
        Ok(hps_domain::LinuxDiagnostics {
            epoch: self.event_epoch().into(),
            scope: "read_only_current_namespace_and_owned_capture".into(),
            topology,
            capture: self.linux_capture_status().await,
        })
    }
    pub async fn database_backup(
        &self,
    ) -> Result<hps_storage::backup::Snapshot, hps_storage::backup::BackupError> {
        self.store.backup().await
    }
    pub async fn boot(
        store: Store,
        overrides: StartupOverrides,
    ) -> Result<Arc<Self>, ApplicationError> {
        let workspace = store.workspace().await?;
        let ip2region_dir = store
            .database_path
            .as_deref()
            .and_then(std::path::Path::parent)
            .map(|dir| dir.join("ip2region"));
        let base_config = workspace.desired.config;
        let mut config = base_config.clone();
        overrides.apply(&mut config);
        let preparing = config.clone();
        let (prepared, ip2region) = tokio::task::spawn_blocking(move || {
            let prepared = prepare_engine(&preparing, None)?;
            Ok::<_, ApplicationError>((prepared, ip2region::Ip2Region::new(ip2region_dir)))
        })
        .await
        .map_err(|_| ApplicationError::Worker)??;
        let engine = prepared.engine;
        engine.set_generation(workspace.desired.revision.id);
        for control in store.node_controls().await? {
            engine.node_registry().publish(control);
        }
        engine.prepare_enabled(None).await?;
        let dns_server = dns::listener(&prepared.dns, None).await?;
        let capture = prepared.capture.ready(&prepared.dns).await?;
        let transparent = prepared.transparent.ready().await?;
        engine.start_enabled().await?;
        let path_base = store
            .database_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(PathBuf::from)
            .unwrap_or(std::env::current_dir().map_err(|_| ApplicationError::Worker)?);
        let service = Arc::new(Self {
            store,
            current: ArcSwap::from_pointee(RuntimeSnapshot {
                revision: workspace.desired.revision.id,
                config,
                base_config,
                engine,
                management_tls: prepared.management_tls,
                health_profiles: prepared.health_profiles,
                dns: prepared.dns,
                dns_server,
                capture,
                transparent,
            }),
            operation: tokio::sync::Mutex::new(()),
            retired: Mutex::new(vec![]),
            retired_dns: Mutex::new(vec![]),
            overrides,
            path_base,
            closed: std::sync::atomic::AtomicBool::new(false),
            pending_restart: Mutex::new(None),
            provider_tasks: tokio_util::task::TaskTracker::new(),
            provider_cancel: tokio_util::sync::CancellationToken::new(),
            provider_slots: Arc::new(tokio::sync::Semaphore::new(8)),
            rule_diagnostics: Arc::new(tokio::sync::Semaphore::new(4)),
            node_operations: Arc::new(tokio::sync::Semaphore::new(4)),
            ip2region: Arc::new(ip2region),
            observations: Default::default(),
            work_slots: Arc::new(tokio::sync::Semaphore::new(16)),
            event_stream_slots: Arc::new(tokio::sync::Semaphore::new(16)),
            work_registration: Mutex::new(()),
            controller_started: std::sync::atomic::AtomicBool::new(false),
            health: Default::default(),
            observability: Default::default(),
            diagnostics: Default::default(),
            alerts: Default::default(),
        });
        if let Err(error) = async {
            service.load_health().await?;
            service.refresh_pool().await
        }
        .await
        {
            let _ = service.shutdown().await;
            return Err(error);
        }
        let current = service.current();
        if let Some(server) = &current.dns_server {
            server.start();
        }
        if let Some(capture) = &current.capture
            && let Err(error) = capture.start(&current.dns)
        {
            service.shutdown().await?;
            return Err(error);
        }
        if let Some(capture) = &current.transparent
            && let Err(error) = capture.publish(current.engine.clone()).await
        {
            service.shutdown().await?;
            return Err(error);
        }
        Ok(service)
    }
    pub async fn linux_capture_status(&self) -> hps_domain::LinuxCaptureStatus {
        let current = self.current();
        if let Some(capture) = &current.transparent {
            capture.status(current.revision).await
        } else {
            hps_domain::LinuxCaptureStatus::unconfigured(current.revision)
        }
    }
    pub async fn linux_capture_overview(
        &self,
    ) -> Result<hps_domain::LinuxCaptureOverview<hps_config::LinuxCaptureConfig>, ApplicationError>
    {
        let workspace = self.store.workspace().await?;
        let current = self.current();
        let status = if let Some(capture) = &current.transparent {
            capture.status(current.revision).await
        } else {
            hps_domain::LinuxCaptureStatus::unconfigured(current.revision)
        };
        Ok(hps_domain::LinuxCaptureOverview {
            epoch: self.event_epoch().into(),
            running_revision: current.revision,
            desired_revision: workspace.desired.revision.id,
            running_configuration: current.config.linux_capture.clone(),
            desired_configuration: workspace.desired.config.linux_capture,
            status,
        })
    }
    pub fn current(&self) -> Arc<RuntimeSnapshot> {
        self.current.load_full()
    }
    pub async fn confirm_startup(self: &Arc<Self>) -> Result<(), ApplicationError> {
        self.store
            .mark_applied(self.current().revision, None)
            .await?;
        self.prune().await?;
        self.start_health_scheduler();
        self.start_pool_controller();
        self.start_observer();
        Ok(())
    }
    pub async fn workspace(&self) -> Result<ConfigWorkspace, ApplicationError> {
        let workspace = self.store.workspace().await?;
        let current = self.current();
        let mut retired = self.retired.lock().unwrap();
        retired.retain(|engine| !engine.is_idle());
        let mut retired_dns = self.retired_dns.lock().unwrap();
        retired_dns.retain(|dns| !dns.is_released());
        let capture_draining = current
            .transparent
            .as_ref()
            .map(|capture| {
                capture
                    .pinned()
                    .iter()
                    .filter(|revision| {
                        **revision != current.engine.generation()
                            && !retired
                                .iter()
                                .any(|engine| engine.generation() == **revision)
                    })
                    .count()
            })
            .unwrap_or(0);
        let mut pending = restart_fields(&current.base_config, &workspace.desired.config);
        if let Some((revision, reasons)) = self.pending_restart.lock().unwrap().as_ref()
            && *revision == workspace.desired.revision.id
        {
            for reason in reasons {
                if !pending.contains(reason) {
                    pending.push(reason.clone());
                }
            }
        }
        Ok(ConfigWorkspace {
            format_version: 1,
            desired_revision: workspace.desired.revision.id,
            running_revision: current.revision,
            current_toml: export(&current.config)?,
            desired_toml: export(&workspace.desired.config)?,
            draft: ConfigDraft {
                version: workspace.draft.version,
                base_revision: workspace.draft.base_revision,
                toml: export(&workspace.draft.config)?,
                updated_at: workspace.draft.updated_at,
            },
            revisions: workspace.revisions.into_iter().map(revision_view).collect(),
            activations: workspace
                .activations
                .into_iter()
                .map(|activation| hps_domain::ConfigActivation {
                    id: activation.id,
                    revision: activation.revision,
                    previous_revision: activation.previous_revision,
                    state: activation.state,
                    created_at: activation.created_at,
                    error_code: activation.error_code,
                })
                .collect(),
            pending_restart: pending,
            storage_path: self
                .store
                .database_path
                .as_ref()
                .map(|path| path.display().to_string()),
            draining_generations: retired.len() + retired_dns.len() + capture_draining,
            startup_overrides: self.overrides.fields(),
            management_certificate: current.management_tls.as_ref().map(|prepared| {
                let info = &prepared.certificate;
                let now = hps_storage::unix_now();
                hps_domain::CertificateStatus {
                    not_before_unix: info.not_before_unix,
                    not_after_unix: info.not_after_unix,
                    valid_now: now >= info.not_before_unix && now <= info.not_after_unix,
                }
            }),
        })
    }
    async fn parse(&self, input: &ConfigInput) -> Result<DaemonConfig, Vec<ConfigDiagnostic>> {
        let workspace = self
            .store
            .workspace()
            .await
            .map_err(|_| vec![diagnostic("storage", "configuration snapshot unavailable")])?;
        if workspace.desired.revision.id != input.expected_revision {
            return Err(vec![diagnostic(
                "expected_revision",
                "configuration changed; reload before editing",
            )]);
        }
        if input
            .expected_draft_version
            .is_some_and(|version| version != workspace.draft.version)
        {
            return Err(vec![diagnostic(
                "expected_draft_version",
                "shared draft changed; reload before editing",
            )]);
        }
        if input.use_draft_credentials
            && (input.expected_draft_version.is_none()
                || workspace.draft.base_revision != input.expected_revision)
        {
            return Err(vec![diagnostic(
                "expected_draft_version",
                "shared draft is based on an older configuration; reload the desired configuration",
            )]);
        }
        let mut config: DaemonConfig =
            toml::from_str(&input.toml).map_err(|error: toml::de::Error| {
                let (line, column) = error
                    .span()
                    .map(|span| {
                        let prefix = &input.toml[..span.start.min(input.toml.len())];
                        (
                            prefix.bytes().filter(|byte| *byte == b'\n').count() + 1,
                            prefix.rsplit('\n').next().unwrap_or("").chars().count() + 1,
                        )
                    })
                    .unwrap_or((1, 1));
                vec![ConfigDiagnostic {
                    path: "toml".into(),
                    message: "invalid TOML syntax or field type".into(),
                    line: Some(line),
                    column: Some(column),
                }]
            })?;
        if input.expected_draft_version.is_some()
            && workspace.desired.config.providers.iter().any(|existing| {
                !config
                    .providers
                    .iter()
                    .any(|provider| provider.id == existing.id)
            })
        {
            return Err(vec![diagnostic(
                "providers",
                "配置缺少已有供应商。请载入期望配置后重试。删除供应商请使用上游供应商页面。",
            )]);
        }
        let reference = if input.use_draft_credentials {
            &workspace.draft.config
        } else {
            &workspace.desired.config
        };
        config
            .restore_redacted(reference)
            .map_err(|error| vec![diagnostic("configuration", &error.to_string())])?;
        config.resolve_paths(&self.path_base);
        Ok(config)
    }
    pub async fn validate(self: &Arc<Self>, input: ConfigInput) -> ConfigValidation {
        match self.validate_owned(input).await {
            Ok(value) => value,
            Err(error) => ConfigValidation {
                valid: false,
                diagnostics: vec![diagnostic("background_work", &error.to_string())],
                changes: vec![],
                restart_required: vec![],
            },
        }
    }
    async fn validate_inner(&self, input: ConfigInput) -> ConfigValidation {
        let candidate = match self.parse(&input).await {
            Ok(candidate) => candidate,
            Err(diagnostics) => {
                return ConfigValidation {
                    valid: false,
                    diagnostics,
                    changes: vec![],
                    restart_required: vec![],
                };
            }
        };
        let current = self.current();
        let changes = changes(&current.config, &candidate);
        let restart_required = restart_fields(&current.base_config, &candidate);
        if let Err(error) = self.validate_route_nodes(&candidate, &current) {
            return ConfigValidation {
                valid: false,
                diagnostics: vec![diagnostic("proxy.routing", &error.to_string())],
                changes,
                restart_required,
            };
        }
        let result = tokio::task::spawn_blocking(move || prepare_engine(&candidate, None)).await;
        let diagnostics = match result {
            Ok(Ok(_)) => vec![],
            Ok(Err(error)) => vec![diagnostic(
                if matches!(error, ApplicationError::Engine(EngineError::Routing)) {
                    "proxy.routing"
                } else {
                    "runtime_preparation"
                },
                &error.to_string(),
            )],
            Err(_) => vec![diagnostic(
                "runtime_preparation",
                "runtime preparation worker could not finish",
            )],
        };
        ConfigValidation {
            valid: diagnostics.is_empty(),
            diagnostics,
            changes,
            restart_required,
        }
    }
    pub async fn save_draft(&self, input: ConfigInput) -> Result<ConfigDraft, ApplicationError> {
        let _operation = self.operation.lock().await;
        let candidate = self
            .parse(&input)
            .await
            .map_err(|diagnostics| parse_error(&diagnostics))?;
        let expected = input
            .expected_draft_version
            .ok_or(ApplicationError::Invalid)?;
        let draft = self
            .store
            .save_draft(input.expected_revision, expected, candidate)
            .await?;
        Ok(ConfigDraft {
            version: draft.version,
            base_revision: draft.base_revision,
            toml: export(&draft.config)?,
            updated_at: draft.updated_at,
        })
    }
    pub async fn create_revision(
        self: &Arc<Self>,
        input: ConfigInput,
    ) -> Result<ConfigRevision, ApplicationError> {
        self.create_revision_owned(input).await
    }
    async fn create_revision_inner(
        &self,
        input: ConfigInput,
    ) -> Result<ConfigRevision, ApplicationError> {
        let _operation = self.operation.lock().await;
        if self.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(EngineError::ShuttingDown.into());
        }
        let candidate = self
            .parse(&input)
            .await
            .map_err(|diagnostics| parse_error(&diagnostics))?;
        let preparing = candidate.clone();
        self.validate_route_nodes(&candidate, &self.current())?;
        tokio::task::spawn_blocking(move || prepare_engine(&preparing, None))
            .await
            .map_err(|_| ApplicationError::Worker)??;
        let revision = revision_view(
            self.store
                .create_revision(input.expected_revision, candidate, input.note)
                .await?,
        );
        self.prune().await?;
        Ok(revision)
    }
    pub async fn activate(
        self: &Arc<Self>,
        input: ConfigActivate,
    ) -> Result<ConfigActivationResult, ApplicationError> {
        self.tracked(move |service| async move { service.activate_inner(input).await })
            .await
    }
    async fn activate_inner(
        &self,
        input: ConfigActivate,
    ) -> Result<ConfigActivationResult, ApplicationError> {
        let _operation = self.operation.lock().await;
        self.activate_locked(input).await
    }
    async fn activate_locked(
        &self,
        input: ConfigActivate,
    ) -> Result<ConfigActivationResult, ApplicationError> {
        if self.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(EngineError::ShuttingDown.into());
        }
        let workspace = self.store.workspace().await?;
        if workspace.desired.revision.id != input.expected_revision {
            return Err(StorageError::Conflict.into());
        }
        let target = self.store.revision(input.revision).await?;
        if target.revision.applied_at.is_none()
            && input.revision != input.expected_revision
            && target.revision.parent_id != Some(input.expected_revision)
        {
            return Err(StorageError::Conflict.into());
        }
        let current = self.current();
        if let Err(error) = self.validate_route_nodes(&target.config, &current) {
            self.store
                .record_failure(
                    input.revision,
                    input.expected_revision,
                    "routing_node_unavailable",
                )
                .await?;
            return Err(error);
        }
        let lease_sources_changed = serde_json::to_value(&current.base_config.providers)
            .map_err(|_| ApplicationError::Invalid)?
            != serde_json::to_value(&target.config.providers)
                .map_err(|_| ApplicationError::Invalid)?;
        let mut restart_required = restart_fields(&current.base_config, &target.config);
        let mut config = target.config.clone();
        self.overrides.apply(&mut config);
        let prepare = config.clone();
        let previous = current.clone();
        let prepared =
            match tokio::task::spawn_blocking(move || prepare_engine(&prepare, Some(&previous)))
                .await
                .map_err(|_| ApplicationError::Worker)?
            {
                Ok(candidate) => candidate,
                Err(error) => {
                    self.store
                        .record_failure(
                            input.revision,
                            input.expected_revision,
                            "configuration_preparation_failed",
                        )
                        .await?;
                    return Err(error);
                }
            };
        if current
            .management_tls
            .as_ref()
            .map(|prepared| &prepared.certificate.fingerprint)
            != prepared
                .management_tls
                .as_ref()
                .map(|prepared| &prepared.certificate.fingerprint)
            && !restart_required
                .iter()
                .any(|field| field == "management_tls")
        {
            restart_required.push("management_tls.certificate_contents".into());
        }
        let candidate = prepared.engine;
        if prepared.capture.requires_restart(current.capture.as_ref())
            && !restart_required.iter().any(|s| s == "dns.capture")
        {
            restart_required.push("dns.capture".into());
        }
        if prepared
            .transparent
            .requires_restart(current.transparent.as_ref())
            && !restart_required.iter().any(|s| s == "linux_capture")
        {
            restart_required.push("linux_capture".into());
        }
        if !restart_required.is_empty() || input.defer_until_restart {
            let activation_id = self
                .store
                .activate(input.revision, input.expected_revision, true)
                .await?;
            let restart_required = if restart_required.is_empty() {
                vec!["explicit_restart_requested".into()]
            } else {
                restart_required
            };
            *self.pending_restart.lock().unwrap() =
                Some((input.revision, restart_required.clone()));
            return Ok(ConfigActivationResult {
                activation_id,
                desired_revision: input.revision,
                running_revision: current.revision,
                state: "pending_restart".into(),
                restart_required,
            });
        }
        if config.linux_capture.is_none()
            && current.engine.preparation_fingerprint() == candidate.preparation_fingerprint()
            && current.dns.fingerprint() == prepared.dns.fingerprint()
            && serde_json::to_value(&current.base_config.proxy)
                .map_err(|_| ApplicationError::Invalid)?
                == serde_json::to_value(&target.config.proxy)
                    .map_err(|_| ApplicationError::Invalid)?
            && serde_json::to_value(&current.base_config.providers)
                .map_err(|_| ApplicationError::Invalid)?
                == serde_json::to_value(&target.config.providers)
                    .map_err(|_| ApplicationError::Invalid)?
            && serde_json::to_value(&current.base_config.subscriptions)
                .map_err(|_| ApplicationError::Invalid)?
                == serde_json::to_value(&target.config.subscriptions)
                    .map_err(|_| ApplicationError::Invalid)?
            && current
                .health_profiles
                .iter()
                .map(|p| &p.fingerprint)
                .eq(prepared.health_profiles.iter().map(|p| &p.fingerprint))
            && serde_json::to_value(&current.base_config.health)
                .map_err(|_| ApplicationError::Invalid)?
                == serde_json::to_value(&target.config.health)
                    .map_err(|_| ApplicationError::Invalid)?
        {
            let activation_id = self
                .store
                .activate(input.revision, input.expected_revision, false)
                .await?;
            self.current.store(Arc::new(RuntimeSnapshot {
                revision: input.revision,
                config,
                base_config: target.config,
                engine: current.engine.clone(),
                management_tls: prepared.management_tls,
                health_profiles: prepared.health_profiles,
                dns: prepared.dns,
                dns_server: current.dns_server.clone(),
                capture: current.capture.clone(),
                transparent: current.transparent.clone(),
            }));
            *self.pending_restart.lock().unwrap() = None;
            self.store
                .mark_applied(input.revision, Some(activation_id))
                .await?;
            self.prune().await?;
            return Ok(ConfigActivationResult {
                activation_id,
                desired_revision: input.revision,
                running_revision: input.revision,
                state: "applied".into(),
                restart_required: vec![],
            });
        }
        {
            let mut retired = self.retired.lock().unwrap();
            retired.retain(|engine| !engine.is_idle());
            let mut retired_dns = self.retired_dns.lock().unwrap();
            retired_dns.retain(|dns| !dns.is_released());
            let capture_pins = current
                .transparent
                .as_ref()
                .map(|c| c.pinned())
                .unwrap_or_default();
            let extra = capture_pins
                .iter()
                .filter(|revision| {
                    **revision != current.engine.generation()
                        && !retired.iter().any(|e| e.generation() == **revision)
                })
                .count();
            if retired.len() + retired_dns.len() + extra >= 32
                || (capture_pins.len() >= 32 && !capture_pins.contains(&input.revision))
            {
                return Err(ApplicationError::GenerationBudget);
            }
        }
        if let Err(error) = candidate.prepare_enabled(Some(&current.engine)).await {
            self.store
                .record_failure(
                    input.revision,
                    input.expected_revision,
                    "listen_preparation_failed",
                )
                .await?;
            return Err(error.into());
        }
        let dns_server = match dns::listener(&prepared.dns, Some(&current)).await {
            Ok(server) => server,
            Err(error) => {
                self.store
                    .record_failure(
                        input.revision,
                        input.expected_revision,
                        "dns_listen_preparation_failed",
                    )
                    .await?;
                return Err(error);
            }
        };
        let capture = match prepared.capture.ready(&prepared.dns).await {
            Ok(capture) => capture,
            Err(error) => {
                self.store
                    .record_failure(
                        input.revision,
                        input.expected_revision,
                        "dns_capture_preparation_failed",
                    )
                    .await?;
                return Err(error);
            }
        };
        let transparent = match prepared.transparent.ready().await {
            Ok(value) => value,
            Err(error) => {
                self.store
                    .record_failure(
                        input.revision,
                        input.expected_revision,
                        "transparent_preparation_failed",
                    )
                    .await?;
                return Err(error);
            }
        };
        let activation_id = self
            .store
            .activate(input.revision, input.expected_revision, false)
            .await?;
        candidate.set_generation(input.revision);
        if let Err(error) = candidate.start_enabled().await {
            candidate.shutdown().await;
            self.store
                .rollback_publication(
                    activation_id,
                    input.revision,
                    workspace.desired.revision.id,
                    current.revision,
                    "listen_publication_failed",
                )
                .await?;
            return Err(error.into());
        }
        if let Some(capture) = &capture
            && let Err(error) = capture.start(&prepared.dns)
        {
            let cleanup = if current
                .capture
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(old, capture))
            {
                capture.restore_resolver(&current.dns);
                Ok(())
            } else {
                capture.shutdown().await
            };
            candidate.shutdown().await;
            self.store
                .rollback_publication(
                    activation_id,
                    input.revision,
                    workspace.desired.revision.id,
                    current.revision,
                    "dns_capture_publication_failed",
                )
                .await?;
            cleanup?;
            return Err(error);
        }
        if let Some(transparent) = &transparent
            && let Err(error) = transparent.publish(candidate.clone()).await
        {
            if !current
                .transparent
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(old, transparent))
            {
                let _ = transparent.shutdown().await;
            }
            if let Some(capture) = &capture {
                if current
                    .capture
                    .as_ref()
                    .is_some_and(|old| Arc::ptr_eq(old, capture))
                {
                    capture.restore_resolver(&current.dns);
                } else {
                    let _ = capture.shutdown().await;
                }
            }
            candidate.shutdown().await;
            self.store
                .rollback_publication(
                    activation_id,
                    input.revision,
                    workspace.desired.revision.id,
                    current.revision,
                    "transparent_publication_failed",
                )
                .await?;
            return Err(error);
        }
        current.engine.drain_acceptors().await;
        let bootstrap_changed = current.dns.fingerprint() != prepared.dns.fingerprint()
            || !current
                .health_profiles
                .iter()
                .map(|p| &p.fingerprint)
                .eq(prepared.health_profiles.iter().map(|p| &p.fingerprint));
        if let Some(server) = &dns_server {
            server.replace_resolver(prepared.dns.clone());
            server.start();
        }
        self.health.publish_generation(bootstrap_changed, || {
            prepared.dns.activate();
            self.current.store(Arc::new(RuntimeSnapshot {
                revision: input.revision,
                config,
                base_config: target.config,
                engine: candidate,
                management_tls: prepared.management_tls,
                health_profiles: prepared.health_profiles,
                dns: prepared.dns,
                dns_server: dns_server.clone(),
                capture,
                transparent,
            }))
        });
        if current.dns.fingerprint() != self.current().dns.fingerprint() {
            current.dns.retire();
            self.retired_dns.lock().unwrap().push(current.dns.clone());
        }
        if let Some(old) = &current.dns_server
            && !dns_server.as_ref().is_some_and(|new| Arc::ptr_eq(old, new))
        {
            old.shutdown().await;
        }
        // Subscription snapshots are already prepared on the candidate engine.
        // Unrelated lease reloads cannot turn a committed subscription update into
        // a reported failure or delay its visibility.
        if lease_sources_changed {
            self.refresh_pool().await?;
        }
        self.retired.lock().unwrap().push(current.engine.clone());
        *self.pending_restart.lock().unwrap() = None;
        self.store
            .mark_applied(input.revision, Some(activation_id))
            .await?;
        self.prune().await?;
        Ok(ConfigActivationResult {
            activation_id,
            desired_revision: input.revision,
            running_revision: input.revision,
            state: "applied".into(),
            restart_required: vec![],
        })
    }
    pub async fn export_revision(&self, id: i64) -> Result<String, ApplicationError> {
        export(&self.store.revision(id).await?.config)
    }
    pub async fn rollback(
        self: &Arc<Self>,
        input: ConfigActivate,
    ) -> Result<ConfigActivationResult, ApplicationError> {
        if self
            .store
            .revision(input.revision)
            .await?
            .revision
            .applied_at
            .is_none()
        {
            return Err(ApplicationError::Invalid);
        }
        self.activate(input).await
    }
    pub async fn start_inbound(&self, id: &str) -> Result<InboundStatus, ApplicationError> {
        let _operation = self.operation.lock().await;
        Ok(self.current().engine.start(id).await?)
    }
    pub async fn stop_inbound(&self, id: &str) -> Result<InboundStatus, ApplicationError> {
        let _operation = self.operation.lock().await;
        self.current().engine.stop(id).await?;
        let retired = self.retired.lock().unwrap().clone();
        for engine in retired {
            match engine.stop(id).await {
                Ok(_) | Err(EngineError::NotFound) => {}
                Err(error) => return Err(error.into()),
            }
        }
        self.current()
            .engine
            .status()
            .inbounds
            .into_iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| EngineError::NotFound.into())
    }
    pub async fn save_inbound(
        self: &Arc<Self>,
        inbound: hps_config::InboundConfig,
    ) -> Result<ConfigActivationResult, ApplicationError> {
        self.tracked(move |service| async move {
            let current = service.current();
            let mut config = current.base_config.clone();
            let id = inbound.id.clone();
            let updated = if let Some(slot) = config
                .proxy
                .inbounds
                .iter_mut()
                .find(|entry| entry.id == id)
            {
                *slot = inbound;
                true
            } else {
                config.proxy.inbounds.push(inbound);
                false
            };
            config
                .restore_redacted(&current.base_config)
                .map_err(|_| ApplicationError::Invalid)?;
            let revision = service
                .create_revision(ConfigInput {
                    toml: toml::to_string(&config).map_err(|_| ApplicationError::Invalid)?,
                    expected_revision: current.revision,
                    expected_draft_version: None,
                    note: if updated {
                        format!("Update inbound {id}")
                    } else {
                        format!("Add inbound {id}")
                    },
                    use_draft_credentials: false,
                })
                .await?;
            service
                .activate(ConfigActivate {
                    revision: revision.id,
                    expected_revision: current.revision,
                    defer_until_restart: false,
                })
                .await
        })
        .await
    }
    pub async fn delete_inbound(
        self: &Arc<Self>,
        id: &str,
    ) -> Result<ConfigActivationResult, ApplicationError> {
        let id = id.to_owned();
        self.tracked(move |service| async move {
            let current = service.current();
            let mut config = current.base_config.clone();
            let before = config.proxy.inbounds.len();
            config.proxy.inbounds.retain(|entry| entry.id != id);
            if config.proxy.inbounds.len() == before {
                return Err(EngineError::NotFound.into());
            }
            config.validate().map_err(|_| ApplicationError::Invalid)?;
            let revision = service
                .create_revision(ConfigInput {
                    toml: toml::to_string(&config).map_err(|_| ApplicationError::Invalid)?,
                    expected_revision: current.revision,
                    expected_draft_version: None,
                    note: format!("Remove inbound {id}"),
                    use_draft_credentials: false,
                })
                .await?;
            service
                .activate(ConfigActivate {
                    revision: revision.id,
                    expected_revision: current.revision,
                    defer_until_restart: false,
                })
                .await
        })
        .await
    }
    async fn prune(&self) -> Result<(), ApplicationError> {
        let current = self.current();
        let mut pinned = vec![current.revision, current.engine.generation()];
        {
            let mut retired = self.retired.lock().unwrap();
            retired.retain(|engine| !engine.is_idle());
            pinned.extend(retired.iter().map(|engine| engine.generation()));
        }
        if let Some(capture) = &current.transparent {
            pinned.extend(capture.pinned());
        }
        self.store
            .prune_versions(current.config.retention.config_versions, pinned)
            .await?;
        Ok(())
    }
    pub async fn shutdown(&self) -> Result<(), ApplicationError> {
        let _operation = self.operation.lock().await;
        {
            let _registration = self.work_registration.lock().unwrap();
            if self.closed.swap(true, std::sync::atomic::Ordering::AcqRel) {
                return Ok(());
            }
            self.provider_tasks.close();
        }
        self.provider_cancel.cancel();
        drop(_operation);
        self.provider_tasks.wait().await;
        let transparent_error = if let Some(capture) = &self.current().transparent {
            capture.shutdown().await.err()
        } else {
            None
        };
        self.current().dns.shutdown().await;
        let retired_dns = std::mem::take(&mut *self.retired_dns.lock().unwrap());
        for dns in retired_dns {
            dns.shutdown().await;
        }
        let capture_error = if let Some(capture) = &self.current().capture {
            capture.shutdown().await.err()
        } else {
            None
        };
        if let Some(server) = &self.current().dns_server {
            server.shutdown().await;
        }
        self.current().engine.shutdown().await;
        let retired = std::mem::take(&mut *self.retired.lock().unwrap());
        for engine in retired {
            engine.shutdown().await;
        }
        self.store
            .observe_lease_clock(
                self.current()
                    .engine
                    .dynamic_pool()
                    .logical_now()
                    .min(i64::MAX as u64) as i64,
            )
            .await?;
        self.store.close().await?;
        if let Some(error) = transparent_error.or(capture_error) {
            return Err(error);
        }
        Ok(())
    }
}
fn parse_error(diagnostics: &[ConfigDiagnostic]) -> ApplicationError {
    if diagnostics
        .iter()
        .any(|error| error.path.starts_with("expected_"))
    {
        StorageError::Conflict.into()
    } else {
        ApplicationError::Invalid
    }
}
fn diagnostic(path: &str, message: &str) -> ConfigDiagnostic {
    ConfigDiagnostic {
        path: path.into(),
        message: message.into(),
        line: None,
        column: None,
    }
}
fn revision_view(revision: hps_storage::Revision) -> ConfigRevision {
    ConfigRevision {
        id: revision.id,
        parent_id: revision.parent_id,
        checksum: revision.checksum,
        created_at: revision.created_at,
        note: revision.note,
        applied_at: revision.applied_at,
    }
}
fn export(config: &DaemonConfig) -> Result<String, ApplicationError> {
    toml::to_string_pretty(&config.redacted())
        .map(|body| {
            format!(
                "# honk-proxy-server configuration format_version=1; credentials redacted\n{body}"
            )
        })
        .map_err(|_| ApplicationError::Invalid)
}
struct PreparedRuntime {
    capture: dns_capture::PreparedCapture,
    transparent: transparent::Prepared,
    dns: hps_dns::Resolver,
    health_profiles: Vec<hps_health::PreparedProfile>,
    engine: Arc<Engine>,
    management_tls: Option<hps_engine::tls::PreparedServer>,
}
fn prepare_proxy_engine(
    config: &DaemonConfig,
    previous: Option<&Arc<Engine>>,
) -> Result<Arc<Engine>, ApplicationError> {
    #[cfg(target_os = "linux")]
    let engine = if let Some(capture) = &config.linux_capture {
        Engine::with_capture(
            config.proxy.clone(),
            previous,
            hps_engine::routing::RoutingCapabilities {
                local_process: capture.local_cgroup.is_some(),
                udp: capture.udp,
            },
        )?
    } else {
        Engine::with_previous(config.proxy.clone(), previous)?
    };
    #[cfg(not(target_os = "linux"))]
    let engine = Engine::with_previous(config.proxy.clone(), previous)?;
    let nodes = config
        .subscriptions
        .iter()
        .filter(|s| s.enabled)
        .filter_map(|source| source.snapshot.as_ref().map(|snapshot| (source, snapshot)))
        .flat_map(|(source, snapshot)| {
            snapshot
                .nodes
                .iter()
                .cloned()
                .map(|upstream| hps_engine::pool::PoolNode {
                    provider_id: source.source_id(),
                    fingerprint: hps_provider::subscription::fingerprint(source),
                    upstream,
                    min_remaining_secs: 0,
                    location: None,
                })
        })
        .collect();
    engine
        .prepare_subscription_nodes(nodes)
        .map_err(|_| ApplicationError::Invalid)?;
    Ok(engine)
}
fn prepare_engine(
    config: &DaemonConfig,
    previous: Option<&RuntimeSnapshot>,
) -> Result<PreparedRuntime, ApplicationError> {
    tracing_subscriber::EnvFilter::try_new(&config.log_filter)
        .map_err(|_| ApplicationError::Invalid)?;
    let management_tls = if let Some(tls) = &config.management_tls {
        let prepared =
            hps_engine::tls::prepare_server(tls).map_err(|_| ApplicationError::Invalid)?;
        if !prepared.certificate.valid_now {
            return Err(ApplicationError::Invalid);
        }
        Some(prepared)
    } else {
        None
    };
    let dns = dns::prepare(config, previous)?;
    let capture = dns_capture::PreparedCapture::prepare(config, previous)?;
    let transparent = transparent::Prepared::prepare(config, previous)?;
    let engine = prepare_proxy_engine(config, previous.map(|p| &p.engine))?;
    let health_profiles = prepare_network(config, &engine, &dns)?;
    if engine.status().inbounds.iter().any(|entry| {
        entry
            .certificate
            .as_ref()
            .is_some_and(|info| !info.valid_now)
    }) {
        return Err(ApplicationError::Invalid);
    }
    Ok(PreparedRuntime {
        capture,
        transparent,
        dns,
        health_profiles,
        engine,
        management_tls,
    })
}
fn restart_fields(current: &DaemonConfig, target: &DaemonConfig) -> Vec<String> {
    let before = serde_json::to_value(current.redacted()).expect("config serialization");
    let after = serde_json::to_value(target.redacted()).expect("config serialization");
    let mut fields = ["management_listen", "management_tls", "log_filter"]
        .into_iter()
        .filter(|field| before[*field] != after[*field])
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if current.linux_capture.is_some() && current.linux_capture != target.linux_capture {
        fields.push("linux_capture".into());
    }
    if current.dns.capture.is_some() && current.dns.capture != target.dns.capture {
        fields.push("dns.capture".into());
    }
    fields
}
fn changes(current: &DaemonConfig, target: &DaemonConfig) -> Vec<ConfigChange> {
    fn walk(
        path: String,
        before: &serde_json::Value,
        after: &serde_json::Value,
        out: &mut Vec<ConfigChange>,
    ) {
        if before == after {
            return;
        }
        if let (Some(before), Some(after)) = (before.as_object(), after.as_object()) {
            let keys: std::collections::BTreeSet<_> = before.keys().chain(after.keys()).collect();
            for key in keys {
                walk(
                    if path.is_empty() {
                        key.clone()
                    } else {
                        format!("{path}.{key}")
                    },
                    before.get(key).unwrap_or(&serde_json::Value::Null),
                    after.get(key).unwrap_or(&serde_json::Value::Null),
                    out,
                );
            }
        } else {
            let restart = ["management_listen", "management_tls", "log_filter"]
                .iter()
                .any(|field| path == *field || path.starts_with(&format!("{field}.")));
            out.push(ConfigChange {
                path,
                before: before.clone(),
                after: after.clone(),
                apply_mode: if restart { "restart" } else { "live" }.into(),
            });
        }
    }
    let mut out = vec![];
    walk(
        String::new(),
        &serde_json::to_value(current.redacted()).unwrap(),
        &serde_json::to_value(target.redacted()).unwrap(),
        &mut out,
    );
    if current.dns.capture.is_some() {
        for change in &mut out {
            if change.path == "dns.capture" || change.path.starts_with("dns.capture.") {
                change.apply_mode = "restart".into();
            }
        }
    }
    if current.linux_capture.is_some() {
        for change in &mut out {
            if change.path == "linux_capture" || change.path.starts_with("linux_capture.") {
                change.apply_mode = "restart".into();
            }
        }
    }
    for upstream in &target.proxy.upstreams {
        let before = current
            .proxy
            .upstreams
            .iter()
            .find(|old| old.id == upstream.id)
            .and_then(|old| old.credentials.as_ref())
            .map(|credentials| (&credentials.username, &credentials.password));
        let after = upstream
            .credentials
            .as_ref()
            .map(|credentials| (&credentials.username, &credentials.password));
        if before != after {
            out.push(ConfigChange {
                path: format!("proxy.upstreams.{}.credentials", upstream.id),
                before: serde_json::Value::String("[REDACTED]".into()),
                after: serde_json::Value::String("[REDACTED: changed]".into()),
                apply_mode: "live".into(),
            });
        }
    }
    for provider in &target.providers {
        if let Some(old) = current.providers.iter().find(|old| old.id == provider.id)
            && hps_provider::fingerprint(old) != hps_provider::fingerprint(provider)
            && serde_json::to_value(old.redacted()).unwrap()
                == serde_json::to_value(provider.redacted()).unwrap()
        {
            out.push(ConfigChange {
                path: format!("providers.{}.credentials", provider.id),
                before: serde_json::json!("[REDACTED]"),
                after: serde_json::json!("[REDACTED: changed]"),
                apply_mode: "live".into(),
            });
        }
    }
    out
}

fn prepare_network(
    config: &DaemonConfig,
    engine: &Arc<Engine>,
    dns: &hps_dns::Resolver,
) -> Result<Vec<hps_health::PreparedProfile>, ApplicationError> {
    if config.dns.enabled {
        engine.configure_resolver(Some(Arc::new(dns.clone())));
    }
    let health_profiles = if config.health.enabled {
        config
            .health
            .profiles
            .iter()
            .filter(|p| p.enabled && p.transport == hps_domain::HealthTransport::Tcp)
            .cloned()
            .map(|profile| {
                hps_health::PreparedProfile::prepare(profile).map(|profile| {
                    if config.dns.enabled {
                        profile.with_resolver(Arc::new(dns.clone()), dns.fingerprint())
                    } else {
                        profile
                    }
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| ApplicationError::Invalid)?
    } else {
        vec![]
    };
    engine.configure_health(hps_engine::health::HealthPolicy {
        enabled: config.health.enabled,
        profiles: health_profiles
            .iter()
            .map(|p| (p.fingerprint.clone(), p.profile.transport, p.profile.family))
            .collect(),
        max_staleness_secs: config.health.max_staleness_secs,
        traffic_failure_threshold: config.health.traffic_failure_threshold,
    });
    engine.set_provider_sources(
        config
            .providers
            .iter()
            .filter(|p| p.enabled)
            .map(|p| (p.id.clone(), hps_provider::fingerprint(p)))
            .chain(
                config
                    .subscriptions
                    .iter()
                    .filter(|s| s.enabled)
                    .map(|s| (s.source_id(), hps_provider::subscription::fingerprint(s))),
            )
            .collect(),
    );
    engine.set_provider_lifetimes(
        config
            .providers
            .iter()
            .map(|p| {
                (
                    p.id.clone(),
                    if p.refill.enabled {
                        p.min_remaining_secs.max(p.refill.retire_before_secs)
                    } else {
                        p.min_remaining_secs
                    },
                )
            })
            .collect(),
    );
    engine.set_provider_source_protocols(
        config
            .providers
            .iter()
            .filter(|p| p.enabled)
            .map(|p| (p.id.clone(), p.protocol))
            .collect(),
    );
    engine.configure_provider_failover(
        config
            .providers
            .iter()
            .filter(|p| p.enabled && p.kind == hps_config::ProviderKind::Kuaidaili)
            .map(|p| p.id.clone())
            .collect(),
        config
            .providers
            .iter()
            .filter(|p| p.enabled && p.refill.enabled)
            .map(|p| p.id.clone())
            .collect(),
    );
    Ok(health_profiles)
}
