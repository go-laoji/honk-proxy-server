use crate::{ConfigError, ProxyProtocol, UpstreamCredentials, valid_host};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Kuaidaili,
    YunFree,
    #[default]
    Json,
    Text,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseMode {
    #[default]
    AppendLeases,
    ReplaceSnapshot,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum FetchMethod {
    #[default]
    Get,
    Post,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderAuth {
    #[default]
    None,
    Token {
        secret_id: String,
        token: String,
    },
    HmacSha1 {
        secret_id: String,
        secret_key: String,
    },
}
impl std::fmt::Debug for ProviderAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProviderAuth([REDACTED])")
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JsonFields {
    pub list: String,
    pub host: String,
    pub port: String,
    pub ttl: Option<String>,
    pub expires_at: Option<String>,
    pub expiry_milliseconds: bool,
}
impl Default for JsonFields {
    fn default() -> Self {
        Self {
            list: "/data/proxies".into(),
            host: "/ip".into(),
            port: "/port".into(),
            ttl: Some("/ttl".into()),
            expires_at: None,
            expiry_milliseconds: false,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub kind: ProviderKind,
    /// Endpoint never contains credentials or query parameters. Use params/headers/auth.
    pub endpoint: String,
    pub method: FetchMethod,
    pub params: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
    pub auth: ProviderAuth,
    pub protocol: ProxyProtocol,
    pub count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count_parameter: Option<String>,
    pub ttl_secs: Option<u64>,
    /// For Kuaidaili, require a vendor lifetime even for orders that do not support lookup.
    /// When false, an explicitly configured TTL can be used for those orders only.
    pub query_valid_time: bool,
    pub min_remaining_secs: u64,
    pub mode: LeaseMode,
    pub full_snapshot: bool,
    pub minimum_snapshot_percent: u8,
    pub min_interval_secs: u64,
    pub timeout_ms: u64,
    pub max_response_bytes: usize,
    pub fetch_proxy: Option<String>,
    pub upstream_credentials: Option<UpstreamCredentials>,
    pub json: JsonFields,
    #[serde(skip_serializing_if = "RefillConfig::is_default")]
    pub refill: RefillConfig,
}
impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            enabled: false,
            kind: ProviderKind::Json,
            endpoint: String::new(),
            method: FetchMethod::Get,
            params: BTreeMap::new(),
            headers: BTreeMap::new(),
            auth: ProviderAuth::None,
            protocol: ProxyProtocol::Http,
            count: 10,
            count_parameter: None,
            ttl_secs: None,
            query_valid_time: false,
            min_remaining_secs: 30,
            mode: LeaseMode::AppendLeases,
            full_snapshot: false,
            minimum_snapshot_percent: 50,
            min_interval_secs: 60,
            timeout_ms: 10000,
            max_response_bytes: 2 * 1024 * 1024,
            fetch_proxy: None,
            upstream_credentials: None,
            json: JsonFields::default(),
            refill: RefillConfig::default(),
        }
    }
}
impl std::fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Endpoints, headers and generic parameters may all contain vendor secrets.
        f.debug_struct("ProviderConfig")
            .field("id", &self.id)
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}
impl ProviderConfig {
    pub fn validate(&self) -> Result<(), ConfigError> {
        let fixed_ttl = if self.kind == ProviderKind::Kuaidaili && self.query_valid_time {
            None
        } else {
            self.ttl_secs
        };
        self.refill
            .validate(self.count, fixed_ttl, self.min_remaining_secs)?;
        let invalid = || {
            ConfigError::Invalid("invalid provider configuration; check ID, endpoint, lease, limits and authentication fields".into())
        };
        let url = url::Url::parse(&self.endpoint).map_err(|_| invalid())?;
        if !super::proxy::valid_id(&self.id)
            || self.name.len() > 128
            || !matches!(url.scheme(), "https" | "http")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !(1..=1000).contains(&self.count)
            || !(100..=120000).contains(&self.timeout_ms)
            || !(1024..=4 * 1024 * 1024).contains(&self.max_response_bytes)
            || !(1..=86400).contains(&self.min_interval_secs)
            || self.min_remaining_secs > 86400
            || self
                .ttl_secs
                .is_some_and(|ttl| ttl == 0 || ttl > 31_536_000)
            || self.minimum_snapshot_percent > 100
            || (self.mode == LeaseMode::ReplaceSnapshot && !self.full_snapshot)
            || self.params.len() > 64
            || self.headers.len() > 32
            || self
                .params
                .iter()
                .any(|(k, v)| k.is_empty() || k.len() > 128 || v.len() > 4096)
            || self.headers.iter().any(|(k, v)| {
                k.is_empty()
                    || k.len() > 128
                    || v.len() > 4096
                    || k.contains(['\r', '\n'])
                    || v.contains(['\r', '\n'])
            })
        {
            return Err(invalid());
        }
        // Local simulators may serve the real vendor contract over loopback.
        // Never send a plaintext vendor request through a configured fetch proxy.
        let local_mock = self.fetch_proxy.is_none()
            && match url.host() {
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                _ => false,
            };
        if self.kind == ProviderKind::Kuaidaili
            && ((url.scheme() != "https" && !local_mock)
                || self.method != FetchMethod::Get
                || matches!(self.auth, ProviderAuth::None)
                || self
                    .params
                    .keys()
                    .any(|k| !["area", "area_ex", "carrier", "dedup"].contains(&k.as_str()))
                || self.protocol == ProxyProtocol::Https)
        {
            return Err(invalid());
        }
        if matches!(self.kind, ProviderKind::Text | ProviderKind::YunFree)
            && self.ttl_secs.is_none()
        {
            return Err(invalid());
        }
        if self.count_parameter.as_ref().is_some_and(|key| {
            key.is_empty()
                || key.len() > 128
                || !key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                || [
                    "secret_id",
                    "signature",
                    "sign_type",
                    "timestamp",
                    "nonce",
                    "format",
                ]
                .contains(&key.as_str())
        }) {
            return Err(invalid());
        }
        if self.refill.enabled
            && matches!(self.kind, ProviderKind::Json | ProviderKind::Text)
            && self.count_parameter.is_none()
        {
            return Err(ConfigError::Invalid("automatic generic sources require count_parameter for bounded extraction quantities".into()));
        }
        if self.query_valid_time && self.kind != ProviderKind::Kuaidaili {
            return Err(invalid());
        }
        if self.kind == ProviderKind::YunFree
            && (self.method != FetchMethod::Get
                || self.protocol != ProxyProtocol::Http
                || !matches!(self.auth, ProviderAuth::None))
        {
            return Err(invalid());
        }
        let credentials = match &self.auth {
            ProviderAuth::None => None,
            ProviderAuth::Token { secret_id, token } => Some((secret_id, token)),
            ProviderAuth::HmacSha1 {
                secret_id,
                secret_key,
            } => Some((secret_id, secret_key)),
        };
        if credentials.is_some_and(|(id, key)| {
            id.is_empty() || id.len() > 255 || key.is_empty() || key.len() > 4096
        }) {
            return Err(invalid());
        }
        if let Some(proxy) = &self.fetch_proxy
            && proxy != "[REDACTED]"
        {
            let url = url::Url::parse(proxy).map_err(|_| invalid())?;
            if !matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h")
                || url.host_str().is_none()
            {
                return Err(invalid());
            }
        }
        if let Some(c) = &self.upstream_credentials
            && (c.username.is_empty()
                || c.username.contains(':')
                || c.username.len() > 255
                || c.password.len() > 255
                || (self.protocol == ProxyProtocol::Socks5 && c.password.is_empty()))
        {
            return Err(invalid());
        }
        for pointer in [&self.json.list, &self.json.host, &self.json.port]
            .into_iter()
            .chain(self.json.ttl.iter())
            .chain(self.json.expires_at.iter())
        {
            if !pointer.starts_with('/') || pointer.len() > 256 {
                return Err(invalid());
            }
        }
        // Prevent accidental empty/invalid hosts hidden inside a URL parse edge case.
        if !match url.host() {
            Some(url::Host::Domain(host)) => valid_host(host),
            Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)) => true,
            None => false,
        } {
            return Err(invalid());
        }
        Ok(())
    }
    pub fn redacted(&self) -> Self {
        let mut result = self.clone();
        match &mut result.auth {
            ProviderAuth::None => {}
            ProviderAuth::Token { secret_id, token } => {
                *secret_id = "[REDACTED]".into();
                *token = "[REDACTED]".into();
            }
            ProviderAuth::HmacSha1 {
                secret_id,
                secret_key,
            } => {
                *secret_id = "[REDACTED]".into();
                *secret_key = "[REDACTED]".into();
            }
        }
        for value in result.headers.values_mut() {
            *value = "[REDACTED]".into();
        }
        for (key, value) in &mut result.params {
            if sensitive_parameter(key) {
                *value = "[REDACTED]".into();
            }
        }
        if let Some(proxy) = &mut result.fetch_proxy {
            *proxy = "[REDACTED]".into();
        }
        if let Some(c) = &mut result.upstream_credentials {
            c.username = "[REDACTED]".into();
            c.password = "[REDACTED]".into();
        }
        result
    }
    pub fn restore_redacted(&mut self, old: Option<&Self>) -> Result<(), ConfigError> {
        fn restore(value: &mut String, old: Option<&String>) -> Result<(), ConfigError> {
            if value == "[REDACTED]" {
                *value = old
                    .ok_or_else(|| {
                        ConfigError::Invalid(
                            "redacted provider credential has no existing reference".into(),
                        )
                    })?
                    .clone();
            }
            Ok(())
        }
        match &mut self.auth {
            ProviderAuth::None => {}
            ProviderAuth::Token { secret_id, token } => {
                let pair = old.and_then(|o| {
                    if let ProviderAuth::Token { secret_id, token } = &o.auth {
                        Some((secret_id, token))
                    } else {
                        None
                    }
                });
                restore(secret_id, pair.map(|p| p.0))?;
                restore(token, pair.map(|p| p.1))?;
            }
            ProviderAuth::HmacSha1 {
                secret_id,
                secret_key,
            } => {
                let pair = old.and_then(|o| {
                    if let ProviderAuth::HmacSha1 {
                        secret_id,
                        secret_key,
                    } = &o.auth
                    {
                        Some((secret_id, secret_key))
                    } else {
                        None
                    }
                });
                restore(secret_id, pair.map(|p| p.0))?;
                restore(secret_key, pair.map(|p| p.1))?;
            }
        }
        for (k, v) in &mut self.params {
            restore(v, old.and_then(|o| o.params.get(k)))?;
        }
        for (k, v) in &mut self.headers {
            restore(v, old.and_then(|o| o.headers.get(k)))?;
        }
        if let Some(v) = &mut self.fetch_proxy {
            restore(v, old.and_then(|o| o.fetch_proxy.as_ref()))?;
        }
        if let Some(c) = &mut self.upstream_credentials {
            restore(
                &mut c.username,
                old.and_then(|o| o.upstream_credentials.as_ref())
                    .map(|c| &c.username),
            )?;
            restore(
                &mut c.password,
                old.and_then(|o| o.upstream_credentials.as_ref())
                    .map(|c| &c.password),
            )?;
        }
        self.validate()
    }
}
fn sensitive_parameter(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    [
        "key",
        "token",
        "secret",
        "signature",
        "password",
        "auth",
        "credential",
    ]
    .iter()
    .any(|part| key.contains(part))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderSave {
    pub configuration: ProviderConfig,
    pub expected_revision: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefillMode {
    #[default]
    OnDemand,
    Maintain,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RefillConfig {
    pub enabled: bool,
    pub mode: RefillMode,
    pub min_nodes: u32,
    pub target_nodes: u32,
    pub max_nodes: u32,
    pub batch_size: u32,
    pub retire_before_secs: u64,
    pub forecast_secs: u64,
    pub idle_timeout_secs: u64,
    pub daily_request_budget: u32,
    pub daily_node_budget: u32,
    pub backoff_initial_secs: u64,
    pub backoff_max_secs: u64,
    pub failure_limit: u32,
}
impl Default for RefillConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: RefillMode::OnDemand,
            min_nodes: 5,
            target_nodes: 10,
            max_nodes: 20,
            batch_size: 5,
            retire_before_secs: 60,
            forecast_secs: 30,
            idle_timeout_secs: 300,
            daily_request_budget: 10,
            daily_node_budget: 100,
            backoff_initial_secs: 5,
            backoff_max_secs: 900,
            failure_limit: 5,
        }
    }
}
impl RefillConfig {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
    pub fn validate(
        &self,
        max_batch: u32,
        ttl: Option<u64>,
        minimum_lifetime: u64,
    ) -> Result<(), ConfigError> {
        if self.min_nodes == 0
            || self.max_nodes > 100000
            || !(1..=1000).contains(&self.batch_size)
            || !(1..=86400).contains(&self.idle_timeout_secs)
            || self.retire_before_secs > 86400
            || self.forecast_secs > 86400
            || !(1..=1000000).contains(&self.daily_request_budget)
            || !(1..=1000000000).contains(&self.daily_node_budget)
            || !(1..=86400).contains(&self.backoff_initial_secs)
            || self.backoff_max_secs > 86400
            || !(1..=100).contains(&self.failure_limit)
        {
            return Err(ConfigError::Invalid(
                "refill settings are outside the allowed limits for watermarks, batch, lifetime, budget or backoff".into(),
            ));
        }
        if self.min_nodes > self.target_nodes || self.target_nodes > self.max_nodes {
            return Err(ConfigError::Invalid(format!(
                "refill requires min_nodes <= target_nodes <= max_nodes (got {}, {}, {})",
                self.min_nodes, self.target_nodes, self.max_nodes
            )));
        }
        if self.backoff_initial_secs > self.backoff_max_secs {
            return Err(ConfigError::Invalid(format!(
                "refill.backoff_max_secs ({}) must be at least refill.backoff_initial_secs ({})",
                self.backoff_max_secs, self.backoff_initial_secs
            )));
        }
        if self.enabled {
            if self.batch_size > max_batch {
                return Err(ConfigError::Invalid(format!(
                    "refill.batch_size ({}) must not exceed count ({})",
                    self.batch_size, max_batch
                )));
            }
            let window = self
                .retire_before_secs
                .max(minimum_lifetime)
                .saturating_add(self.forecast_secs);
            if let Some(ttl) = ttl
                && ttl <= window
            {
                return Err(ConfigError::Invalid(format!(
                    "ttl_secs ({ttl}) must exceed the refill lifetime window ({window} seconds)"
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod refill_tests {
    use super::*;

    #[test]
    fn enabled_refill_rejects_a_batch_larger_than_the_extraction_limit() {
        let mut refill = RefillConfig {
            batch_size: 2,
            ..Default::default()
        };
        assert!(refill.validate(1, Some(180), 30).is_ok());
        refill.enabled = true;
        let error = refill.validate(1, Some(180), 30).unwrap_err().to_string();
        assert!(error.contains("refill.batch_size (2) must not exceed count (1)"));
        refill.batch_size = 1;
        assert!(refill.validate(1, Some(180), 30).is_ok());
    }
}
