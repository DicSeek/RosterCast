use std::collections::{HashMap, HashSet};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::secrets::{EnvSecretProvider, SecretProvider};

mod route_groups;
pub use route_groups::{
    check_hard_rule_overlaps, normalize_gateway_model_alias, ClassifierFallback, HardRuleOverlap,
    HardRuleOverlapKind, RoleActionObjectPattern, RoleBuiltinTemplate, RoleLocalEvidence,
    RouteClassifierConfig, RouteCondition, RouteDifficulty, RouteGroup, RouteMatchMode,
    RouteMember, RouteNoMatch, RouteRoleConfig, RouteRule, MAX_ROUTE_CONDITIONS,
    MAX_ROUTE_FALLBACKS, MAX_ROUTE_ID_BYTES, MAX_ROUTE_KEYWORDS, MAX_ROUTE_KEYWORD_CHARS,
    MAX_ROUTE_RULES,
};

/// A secret wrapper that never reveals its underlying value in `Debug` or `Display`.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Responses,
    Messages,
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Protocol::Responses => f.write_str("responses"),
            Protocol::Messages => f.write_str("messages"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    Bearer,
    XApiKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Flash,
    Flagship,
}

impl fmt::Display for Tier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Tier::Flash => f.write_str("flash"),
            Tier::Flagship => f.write_str("flagship"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelAlias {
    Auto,
    Fast,
    Strong,
}

impl ModelAlias {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "auto" => Some(Self::Auto),
            "fast" => Some(Self::Fast),
            "strong" => Some(Self::Strong),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Fast => "fast",
            Self::Strong => "strong",
        }
    }
}

impl fmt::Display for ModelAlias {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnrecognizedModelPolicy {
    #[default]
    Reject,
    MapToAuto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretSource {
    #[default]
    EnvOrKeyring,
    Env,
    Keyring,
}

/// The top-level document and the repeatable provider/model entries tolerate
/// unknown keys so that a config written by a newer build still loads (an older
/// build would otherwise reject the whole file — and, before P0-4, could then
/// overwrite it with defaults). Every unknown key is reported as a warning by
/// [`Config::from_toml_str`]. `[server]`, `[routing]` and `[models.capabilities]`
/// stay strict: they are small, hand-edited, and a typo there is worth a hard
/// failure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub providers: Vec<ProviderConfig>,
    #[serde(default)]
    pub models: Vec<ModelConfig>,
    #[serde(default)]
    pub routing: RoutingConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub route_groups: Vec<RouteGroup>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    #[serde(default = "default_listen")]
    pub listen: String,
    /// Explicit opt-in to bind a non-loopback address (e.g. `0.0.0.0:8787` inside Docker
    /// or a trusted private network). Defaults to `false` (loopback-only).
    /// When enabled with a non-loopback address, `resolve_secrets` enforces a strong token.
    #[serde(default)]
    pub allow_non_loopback: bool,
    #[serde(default = "default_token_env")]
    pub token_env: String,
    #[serde(default)]
    pub token_source: SecretSource,
    #[serde(default)]
    pub responses: bool,
    #[serde(default)]
    pub messages: bool,
    /// Chat defaults on when either native HTTP entry is registered. An
    /// explicit value controls Chat independently of the native entries.
    #[serde(default)]
    pub chat: Option<bool>,
    #[serde(default = "default_max_body_bytes")]
    pub max_body_bytes: usize,
    #[serde(default = "default_max_concurrency")]
    pub max_concurrency: usize,
    #[serde(default = "default_connect_timeout_ms")]
    pub connect_timeout_ms: u64,
    #[serde(default = "default_first_byte_timeout_ms")]
    pub first_byte_timeout_ms: u64,
    #[serde(default = "default_stream_idle_timeout_ms")]
    pub stream_idle_timeout_ms: u64,
    #[serde(default = "default_request_timeout_ms")]
    pub request_timeout_ms: u64,
    /// 读取入站请求体的总时限。客户端连上后只发 headers、慢慢滴 body 会
    /// 占住一个并发名额；超时后请求被拒绝并立即归还名额。
    #[serde(default = "default_body_timeout_ms")]
    pub body_timeout_ms: u64,
    #[serde(default = "default_shutdown_grace_ms")]
    pub shutdown_grace_ms: u64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen: default_listen(),
            allow_non_loopback: false,
            token_env: default_token_env(),
            token_source: SecretSource::default(),
            responses: false,
            messages: false,
            chat: None,
            max_body_bytes: default_max_body_bytes(),
            max_concurrency: default_max_concurrency(),
            connect_timeout_ms: default_connect_timeout_ms(),
            first_byte_timeout_ms: default_first_byte_timeout_ms(),
            stream_idle_timeout_ms: default_stream_idle_timeout_ms(),
            request_timeout_ms: default_request_timeout_ms(),
            body_timeout_ms: default_body_timeout_ms(),
            shutdown_grace_ms: default_shutdown_grace_ms(),
        }
    }
}

fn default_listen() -> String {
    "127.0.0.1:8787".to_string()
}

fn default_token_env() -> String {
    "ROUTER_LOCAL_TOKEN".to_string()
}

fn default_max_body_bytes() -> usize {
    4 * 1024 * 1024
}

fn default_max_concurrency() -> usize {
    64
}

fn default_connect_timeout_ms() -> u64 {
    5_000
}

fn default_first_byte_timeout_ms() -> u64 {
    30_000
}

fn default_stream_idle_timeout_ms() -> u64 {
    60_000
}

fn default_request_timeout_ms() -> u64 {
    300_000
}

fn default_body_timeout_ms() -> u64 {
    // 与 request_timeout_ms 的默认值一致：慢速上传的请求体通常在数秒内读完，
    // 300 秒只是兜底，避免一条滴流连接永久占住并发名额。
    300_000
}

fn default_shutdown_grace_ms() -> u64 {
    5_000
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub name: String,
    pub base_url: String,
    pub protocol: Protocol,
    pub api_key_env: String,
    #[serde(default)]
    pub secret_source: SecretSource,
    #[serde(default)]
    pub auth_mode: Option<AuthMode>,
    #[serde(default)]
    pub allow_insecure_loopback: bool,
    #[serde(default)]
    pub default_anthropic_version: Option<String>,
    /// 部分上游（例如按客户端 UA 白名单放行的中转站）会拒绝没有特定 User-Agent 的
    /// 请求。这里由用户显式声明该供应商要求的 UA；网关只按配置发送，不自行冒充
    /// 任何客户端。
    #[serde(default)]
    pub user_agent: Option<String>,
}

impl ProviderConfig {
    pub fn effective_auth_mode(&self) -> AuthMode {
        self.auth_mode.unwrap_or(match self.protocol {
            Protocol::Responses => AuthMode::Bearer,
            Protocol::Messages => AuthMode::XApiKey,
        })
    }

    pub fn normalized_base_url(&self) -> String {
        self.base_url.trim_end_matches('/').to_string()
    }
}

impl ServerConfig {
    /// Whether the inbound Chat Completions endpoint is served.
    pub fn chat_enabled(&self) -> bool {
        self.chat.unwrap_or(self.responses || self.messages)
    }

    /// Returns `true` when `listen` parses as a non-loopback socket address (e.g. `0.0.0.0:8787`).
    pub fn is_non_loopback_listen(&self) -> bool {
        self.listen
            .parse::<SocketAddr>()
            .map(|addr| !addr.ip().is_loopback())
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    #[serde(default)]
    pub text: bool,
    #[serde(default)]
    pub function_tools: bool,
    #[serde(default)]
    pub images: bool,
    #[serde(default)]
    pub structured_output: bool,
    #[serde(default)]
    pub upstream_state: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    None,
    Low,
    Medium,
    High,
    Xhigh,
}

impl ReasoningEffort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelConfig {
    pub provider: String,
    pub id: String,
    /// Legacy routing hint. New model-pool entries need no tier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<Tier>,
    /// Optional per-model reasoning effort override (`None` = follow client/router).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    pub context_window: u64,
    pub max_output_tokens: u64,
    pub capabilities: Capabilities,
    #[serde(default)]
    pub input_price_per_million_usd: Option<f64>,
    #[serde(default)]
    pub output_price_per_million_usd: Option<f64>,
    /// Optional explicit prompt-cache read price (USD per 1M tokens).
    /// When omitted, defaults to 0.10× input price for Messages and 0.25× for Responses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_price_per_million_usd: Option<f64>,
    /// Optional explicit prompt-cache creation/write price (USD per 1M tokens).
    /// When omitted, defaults to 1.25× input price for Messages and 1.0× for Responses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_price_per_million_usd: Option<f64>,
}

impl ModelConfig {
    /// Returns both prices only when both input and output prices are configured.
    pub fn complete_pricing(&self) -> Option<(f64, f64)> {
        match (
            self.input_price_per_million_usd,
            self.output_price_per_million_usd,
        ) {
            (Some(i), Some(o)) => Some((i, o)),
            _ => None,
        }
    }

    /// Returns full pricing (including optional cache read/write overrides) when base
    /// input and output prices are both configured.
    pub fn pricing(&self) -> Option<crate::telemetry::ModelPricing> {
        let (input_per_million_usd, output_per_million_usd) = self.complete_pricing()?;
        Some(crate::telemetry::ModelPricing {
            input_per_million_usd,
            output_per_million_usd,
            cache_read_per_million_usd: self.cache_read_price_per_million_usd,
            cache_write_per_million_usd: self.cache_write_price_per_million_usd,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DifficultyPolicy {
    Conservative,
    #[default]
    Balanced,
    CostFirst,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BasicRoutingConfig {
    #[serde(default)]
    pub flash: Vec<RouteMember>,
    #[serde(default)]
    pub flagship: Vec<RouteMember>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutingConfig {
    /// Deterministic heuristic used by automatic tier routing and difficulty rules.
    #[serde(default)]
    pub difficulty_policy: DifficultyPolicy,
    /// Dynamic candidate ordering policy within the same tier (default: config_order
    /// with automatic circuit-breaker demotion of failing providers).
    #[serde(default)]
    pub provider_selection_policy: crate::routing::health::ProviderSelectionPolicy,
    /// Local semantic routing (L2a feedback memory k-NN + optional L2b role prototypes).
    #[serde(default)]
    pub semantic_routing: crate::routing::semantic::SemanticRoutingConfig,
    /// Optional online Contextual Bandit (LinUCB) + implicit quality-signal learning.
    #[serde(default)]
    pub bandit: crate::routing::bandit::BanditRoutingConfig,
    /// None is legacy inference; Some(empty) explicitly disables basic routing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basic_routing: Option<BasicRoutingConfig>,
    #[serde(default = "default_max_output_tokens")]
    pub default_max_output_tokens: u64,
    #[serde(default)]
    pub max_request_cost_usd: Option<f64>,
    #[serde(default)]
    pub cross_provider_fallback_destinations: Vec<String>,
    #[serde(default = "default_affinity_ttl_secs")]
    pub affinity_ttl_secs: u64,
    #[serde(default = "default_affinity_capacity")]
    pub affinity_capacity: usize,
    /// Extra candidates tried **only** after an unaccepted connect error — never
    /// after an upstream 5xx or 429, which would bill the user twice. The
    /// canonical TOML key is `max_connect_retries`; `max_retries` is still
    /// accepted so existing configs keep loading.
    #[serde(default = "default_max_retries", alias = "max_retries")]
    pub max_connect_retries: usize,
    #[serde(default)]
    pub unrecognized_model_policy: UnrecognizedModelPolicy,
    #[serde(default)]
    pub model_alias_map: HashMap<String, ModelAlias>,
}

impl RoutingConfig {
    pub fn resolve_model_alias(&self, raw: &str) -> Option<ModelAlias> {
        let trimmed = raw.trim();
        if let Some(alias) = ModelAlias::parse(trimmed) {
            return Some(alias);
        }
        if let Some(mapped) = self.model_alias_map.get(trimmed) {
            return Some(*mapped);
        }
        match self.unrecognized_model_policy {
            UnrecognizedModelPolicy::Reject => None,
            UnrecognizedModelPolicy::MapToAuto => Some(ModelAlias::Auto),
        }
    }
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self {
            difficulty_policy: DifficultyPolicy::default(),
            provider_selection_policy: crate::routing::health::ProviderSelectionPolicy::default(),
            semantic_routing: crate::routing::semantic::SemanticRoutingConfig::default(),
            bandit: crate::routing::bandit::BanditRoutingConfig::default(),
            basic_routing: None,
            default_max_output_tokens: default_max_output_tokens(),
            max_request_cost_usd: None,
            cross_provider_fallback_destinations: Vec::new(),
            affinity_ttl_secs: default_affinity_ttl_secs(),
            affinity_capacity: default_affinity_capacity(),
            max_connect_retries: default_max_retries(),
            unrecognized_model_policy: UnrecognizedModelPolicy::default(),
            model_alias_map: HashMap::new(),
        }
    }
}

fn default_max_output_tokens() -> u64 {
    4096
}

fn default_affinity_ttl_secs() -> u64 {
    3600
}

fn default_affinity_capacity() -> usize {
    4096
}

fn default_max_retries() -> usize {
    1
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSecrets {
    pub local_token: SecretString,
    pub provider_keys: HashMap<String, SecretString>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub message: String,
}

impl ConfigError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    /// Parses TOML, ignoring unknown keys but logging each one. This keeps a
    /// config written by a newer version loadable by an older one; strictness
    /// remains where it matters (`[server]`, `[routing]`, capabilities).
    pub fn from_toml_str(raw: &str) -> Result<Self, ConfigError> {
        Self::parse(raw).map(|(cfg, _)| cfg)
    }

    /// Like [`Config::from_toml_str`], but also returns the dotted paths of every
    /// unknown key that was ignored, for surfacing in the UI.
    pub fn parse(raw: &str) -> Result<(Self, Vec<String>), ConfigError> {
        let mut ignored = Vec::new();
        let cfg = serde_ignored::deserialize(toml::Deserializer::new(raw), |path| {
            ignored.push(path.to_string());
        })
        .map_err(|e| ConfigError::new(format!("TOML parse error: {e}")))?;
        for key in &ignored {
            tracing::warn!(key = %key, "配置文件中的未知字段已忽略（可能来自更新版本的配置）");
        }
        Ok((cfg, ignored))
    }

    pub fn from_file(path: &Path) -> Result<Self, ConfigError> {
        let content = std::fs::read_to_string(path).map_err(|e| {
            ConfigError::new(format!(
                "failed to read config file {}: {e}",
                path.display()
            ))
        })?;
        Self::from_toml_str(&content)
    }

    pub fn to_toml_string(&self) -> Result<String, ConfigError> {
        toml::to_string_pretty(self)
            .map_err(|e| ConfigError::new(format!("TOML serialization error: {e}")))
    }

    /// Validates config structure without touching network or environment variables.
    /// Returns non-fatal warnings (e.g. single-tier endpoint configurations).
    pub fn validate_structure(&self) -> Result<Vec<String>, ConfigError> {
        let mut warnings = Vec::new();

        // 1. Server validation
        let listen_addr: SocketAddr = self.server.listen.parse().map_err(|e| {
            ConfigError::new(format!(
                "invalid server.listen address '{}': {e}",
                self.server.listen
            ))
        })?;
        if !listen_addr.ip().is_loopback() {
            if !self.server.allow_non_loopback {
                return Err(ConfigError::new(format!(
                    "server.listen '{}' must be a loopback address (e.g. 127.0.0.1:8787); set server.allow_non_loopback = true (with a strong local token) to explicitly bind a non-loopback interface",
                    self.server.listen
                )));
            }
            warnings.push(format!(
                "server.listen '{}' binds a non-loopback interface (allow_non_loopback = true); restrict network exposure via firewall/Docker port mapping and keep '{}' secret",
                self.server.listen, self.server.token_env
            ));
        }
        if self.server.token_env.trim().is_empty() {
            return Err(ConfigError::new("server.token_env must not be empty"));
        }
        if !self.server.responses && !self.server.messages && !self.server.chat_enabled() {
            return Err(ConfigError::new(
                "at least one inbound endpoint must be enabled",
            ));
        }
        if self.server.max_body_bytes == 0 {
            return Err(ConfigError::new("server.max_body_bytes must be > 0"));
        }
        if !(1..=tokio::sync::Semaphore::MAX_PERMITS).contains(&self.server.max_concurrency) {
            return Err(ConfigError::new(
                "server.max_concurrency is outside the supported semaphore range",
            ));
        }
        if self.server.connect_timeout_ms == 0
            || self.server.first_byte_timeout_ms == 0
            || self.server.stream_idle_timeout_ms == 0
            || self.server.request_timeout_ms == 0
            || self.server.body_timeout_ms == 0
            || self.server.shutdown_grace_ms == 0
        {
            return Err(ConfigError::new("all server timeout values must be > 0"));
        }

        // 2. Routing limits
        if self.routing.default_max_output_tokens == 0 {
            return Err(ConfigError::new(
                "routing.default_max_output_tokens must be > 0",
            ));
        }
        if let Some(cap) = self.routing.max_request_cost_usd {
            if !cap.is_finite() || cap <= 0.0 {
                return Err(ConfigError::new(
                    "routing.max_request_cost_usd must be finite and > 0",
                ));
            }
        }
        if self.routing.affinity_ttl_secs == 0 || self.routing.affinity_capacity == 0 {
            return Err(ConfigError::new(
                "routing.affinity_ttl_secs and routing.affinity_capacity must be > 0",
            ));
        }
        let bandit_cfg = &self.routing.bandit;
        if !bandit_cfg.discount_factor.is_finite()
            || bandit_cfg.discount_factor <= 0.5
            || bandit_cfg.discount_factor > 1.0
        {
            return Err(ConfigError::new(
                "routing.bandit.discount_factor must be finite and in (0.5, 1.0]",
            ));
        }
        if !bandit_cfg.exploration_alpha.is_finite()
            || bandit_cfg.exploration_alpha < 0.0
            || !bandit_cfg.cost_weight.is_finite()
            || bandit_cfg.cost_weight < 0.0
            || !bandit_cfg.latency_weight.is_finite()
            || bandit_cfg.latency_weight < 0.0
        {
            return Err(ConfigError::new(
                "routing.bandit exploration_alpha, cost_weight, and latency_weight must be finite and >= 0",
            ));
        }
        for raw_key in self.routing.model_alias_map.keys() {
            if raw_key.trim().is_empty() {
                return Err(ConfigError::new(
                    "routing.model_alias_map keys must not be empty",
                ));
            }
        }

        // 3. Providers
        if self.providers.is_empty() {
            return Err(ConfigError::new(
                "at least one [[providers]] entry is required",
            ));
        }
        let mut provider_map: HashMap<&str, &ProviderConfig> = HashMap::new();
        for p in &self.providers {
            let name = p.name.trim();
            if name.is_empty() {
                return Err(ConfigError::new("provider.name must not be empty"));
            }
            if provider_map.insert(name, p).is_some() {
                return Err(ConfigError::new(format!(
                    "duplicate provider.name '{name}'"
                )));
            }
            if p.api_key_env.trim().is_empty() {
                return Err(ConfigError::new(format!(
                    "provider '{name}' api_key_env must not be empty"
                )));
            }
            validate_base_url(p)?;
        }

        // 4. Cross-provider fallback destinations
        let mut fallback_seen = HashSet::new();
        for dest in &self.routing.cross_provider_fallback_destinations {
            if !provider_map.contains_key(dest.as_str()) {
                return Err(ConfigError::new(format!(
                    "routing.cross_provider_fallback_destinations references unknown provider '{dest}'"
                )));
            }
            if !fallback_seen.insert(dest.as_str()) {
                return Err(ConfigError::new(format!(
                    "duplicate provider '{dest}' in routing.cross_provider_fallback_destinations"
                )));
            }
        }

        // 5. Models
        if self.models.is_empty() {
            return Err(ConfigError::new(
                "at least one [[models]] entry is required",
            ));
        }
        let mut seen_models: HashSet<(&str, &str)> = HashSet::new();
        for (idx, m) in self.models.iter().enumerate() {
            if m.id.trim().is_empty() {
                return Err(ConfigError::new(format!(
                    "models[{idx}].id must not be empty"
                )));
            }
            if !provider_map.contains_key(m.provider.as_str()) {
                return Err(ConfigError::new(format!(
                    "models[{idx}] ('{}') references unknown provider '{}'",
                    m.id, m.provider
                )));
            }
            if !seen_models.insert((m.provider.as_str(), m.id.as_str())) {
                return Err(ConfigError::new(format!(
                    "duplicate model '{}' under provider '{}'",
                    m.id, m.provider
                )));
            }
            if m.context_window == 0 || m.max_output_tokens == 0 {
                return Err(ConfigError::new(format!(
                    "model '{}' context_window and max_output_tokens must be > 0",
                    m.id
                )));
            }
            if m.max_output_tokens > m.context_window {
                return Err(ConfigError::new(format!(
                    "model '{}' max_output_tokens ({}) exceeds context_window ({})",
                    m.id, m.max_output_tokens, m.context_window
                )));
            }
            if let Some(p) = m.input_price_per_million_usd {
                if !p.is_finite() || p < 0.0 {
                    return Err(ConfigError::new(format!(
                        "model '{}' input_price_per_million_usd must be finite and >= 0",
                        m.id
                    )));
                }
            }
            if let Some(p) = m.output_price_per_million_usd {
                if !p.is_finite() || p < 0.0 {
                    return Err(ConfigError::new(format!(
                        "model '{}' output_price_per_million_usd must be finite and >= 0",
                        m.id
                    )));
                }
            }
            if let Some(p) = m.cache_read_price_per_million_usd {
                if !p.is_finite() || p < 0.0 {
                    return Err(ConfigError::new(format!(
                        "model '{}' cache_read_price_per_million_usd must be finite and >= 0",
                        m.id
                    )));
                }
            }
            if let Some(p) = m.cache_write_price_per_million_usd {
                if !p.is_finite() || p < 0.0 {
                    return Err(ConfigError::new(format!(
                        "model '{}' cache_write_price_per_million_usd must be finite and >= 0",
                        m.id
                    )));
                }
            }
            if m.input_price_per_million_usd.is_some() ^ m.output_price_per_million_usd.is_some() {
                warnings.push(format!(
                    "model '{}' has incomplete pricing; it will be excluded when max_request_cost_usd is set",
                    m.id
                ));
            }
        }

        // Each slot has its own ordering and uniqueness. Cross-slot reuse is legal.
        if let Some(basic) = &self.routing.basic_routing {
            for (slot, members) in [("flash", &basic.flash), ("flagship", &basic.flagship)] {
                let mut seen = HashSet::new();
                for member in members {
                    let key = (member.provider.as_str(), member.id.as_str());
                    if !seen_models.contains(&key) {
                        return Err(ConfigError::new(format!(
                            "routing.basic_routing.{slot} references unknown model '{}/{}'",
                            member.provider, member.id
                        )));
                    }
                    if !seen.insert(key) {
                        return Err(ConfigError::new(format!(
                            "duplicate model '{}/{}' in routing.basic_routing.{slot}",
                            member.provider, member.id
                        )));
                    }
                }
            }
        }
        self.validate_route_groups(&mut warnings)?;

        // Explicitly disabled basic routing is a valid custom-only configuration.
        // Do not emit per-entry, per-tier warnings about deliberately empty slots.
        if !self.is_basic_routing_enabled() {
            if !self.route_groups.iter().any(|group| group.enabled) {
                warnings.push("基础智能路由两档均为空，且没有启用的自定义路由组；请配置基础智能路由或启用自定义路由组。".into());
            }
            return Ok(warnings);
        }

        // 6. Enabled endpoints must have at least one matching candidate.
        //
        if self.server.responses && !self.has_upstream_tier(&[Protocol::Responses], None) {
            warnings.push("server.responses is enabled, but no [[models]] candidate uses a Responses provider; Responses-to-Messages is unsupported".into());
        }
        if self.server.messages && !self.has_upstream_tier(&[Protocol::Messages], None) {
            warnings.push("server.messages is enabled, but no [[models]] candidate uses a 'messages' provider; portable requests are translated to a Responses upstream".into());
        }
        for (entry, enabled, protocols) in [
            (
                "responses",
                self.server.responses,
                &[Protocol::Responses][..],
            ),
            (
                "messages",
                self.server.messages,
                &[Protocol::Messages, Protocol::Responses][..],
            ),
            (
                "chat",
                self.server.chat_enabled(),
                &[Protocol::Responses, Protocol::Messages][..],
            ),
        ] {
            if enabled {
                for (tier, alias) in [(Tier::Flash, "fast"), (Tier::Flagship, "strong")] {
                    if !self.has_upstream_tier(protocols, Some(tier)) {
                        warnings.push(format!(
                            "entry '{entry}' has no '{tier}' candidates; '{alias}' is unavailable"
                        ));
                    }
                }
            }
        }

        Ok(warnings)
    }

    pub fn resolve_secrets(&self) -> Result<ResolvedSecrets, ConfigError> {
        self.resolve_secrets_with(&EnvSecretProvider)
    }

    pub fn resolve_secrets_with(
        &self,
        secret_provider: &dyn SecretProvider,
    ) -> Result<ResolvedSecrets, ConfigError> {
        let local_token = secret_provider
            .get_secret_with_source(&self.server.token_env, self.server.token_source)
            .ok_or_else(|| {
                ConfigError::new(format!(
                    "required secret '{}' (for server.token_env, source={:?}) is not configured or empty",
                    self.server.token_env, self.server.token_source
                ))
            })?;
        if self.server.is_non_loopback_listen() {
            validate_strong_non_loopback_token(local_token.expose(), &self.server.token_env)?;
        }

        let mut provider_keys = HashMap::new();
        for p in &self.providers {
            let key = secret_provider
                .get_secret_with_source(&p.api_key_env, p.secret_source)
                .ok_or_else(|| {
                    ConfigError::new(format!(
                        "required secret '{}' (for provider '{}', source={:?}) is not configured or empty",
                        p.api_key_env, p.name, p.secret_source
                    ))
                })?;
            provider_keys.insert(p.name.clone(), key);
        }
        Ok(ResolvedSecrets {
            local_token,
            provider_keys,
        })
    }

    pub fn load_and_check(
        path: &Path,
    ) -> Result<(Self, ResolvedSecrets, Vec<String>), ConfigError> {
        let cfg = Self::from_file(path)?;
        let warnings = cfg.validate_structure()?;
        let secrets = cfg.resolve_secrets()?;
        Ok((cfg, secrets, warnings))
    }

    pub fn provider_by_name(&self, name: &str) -> Option<&ProviderConfig> {
        self.providers.iter().find(|p| p.name == name)
    }

    /// The single source of truth for basic routing membership and priority.
    /// Never infer from the pool when an explicit (even empty) configuration exists.
    pub fn effective_basic_tier_models(&self, tier: Tier) -> Vec<&ModelConfig> {
        match &self.routing.basic_routing {
            Some(basic) => {
                let members = match tier {
                    Tier::Flash => &basic.flash,
                    Tier::Flagship => &basic.flagship,
                };
                members
                    .iter()
                    .filter_map(|member| {
                        self.models.iter().find(|model| {
                            model.provider == member.provider && model.id == member.id
                        })
                    })
                    .collect()
            }
            None => self
                .models
                .iter()
                .filter(|model| model.tier.unwrap_or(Tier::Flagship) == tier)
                .collect(),
        }
    }

    pub fn is_basic_routing_enabled(&self) -> bool {
        [Tier::Flash, Tier::Flagship]
            .into_iter()
            .any(|tier| !self.effective_basic_tier_models(tier).is_empty())
    }

    /// Static inventory. None checks pool protocol coverage (also used by custom
    /// routes/count_tokens); Some checks only the requested basic routing slot.
    pub(crate) fn has_upstream_tier(&self, protocols: &[Protocol], tier: Option<Tier>) -> bool {
        let models = match tier {
            Some(tier) => self.effective_basic_tier_models(tier),
            None => self.models.iter().collect(),
        };
        models.into_iter().any(|model| {
            model.capabilities.text
                && self
                    .provider_by_name(&model.provider)
                    .is_some_and(|p| protocols.contains(&p.protocol))
        })
    }

    /// Advertise aliases reachable from at least one registered entry point.
    pub fn available_aliases(&self) -> Vec<ModelAlias> {
        let protocols: &[_] = if self.server.messages || self.server.chat_enabled() {
            &[Protocol::Responses, Protocol::Messages]
        } else if self.server.responses {
            &[Protocol::Responses]
        } else {
            &[]
        };
        let mut aliases = Vec::new();
        let flash = self.has_upstream_tier(protocols, Some(Tier::Flash));
        let flagship = self.has_upstream_tier(protocols, Some(Tier::Flagship));
        if flash || flagship {
            aliases.push(ModelAlias::Auto);
        }
        if flash {
            aliases.push(ModelAlias::Fast);
        }
        if flagship {
            aliases.push(ModelAlias::Strong);
        }
        aliases
    }
}

pub fn validate_base_url(p: &ProviderConfig) -> Result<(), ConfigError> {
    let parsed = Url::parse(&p.base_url).map_err(|e| {
        ConfigError::new(format!(
            "provider '{}' has invalid base_url '{}': {e}",
            p.name, p.base_url
        ))
    })?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ConfigError::new(format!(
            "provider '{}' base_url must not embed credentials",
            p.name
        )));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ConfigError::new(format!(
            "provider '{}' base_url must not contain query parameters or fragments",
            p.name
        )));
    }
    let host = parsed.host_str().ok_or_else(|| {
        ConfigError::new(format!("provider '{}' base_url is missing host", p.name))
    })?;

    match parsed.scheme() {
        "https" => {}
        "http" => {
            if !p.allow_insecure_loopback {
                return Err(ConfigError::new(format!(
                    "provider '{}' uses plain http://; set allow_insecure_loopback = true only for explicit local loopback upstreams",
                    p.name
                )));
            }
            if !is_loopback_host(host) {
                return Err(ConfigError::new(format!(
                    "provider '{}' uses plain http:// with non-loopback host '{host}'; public upstreams must use https://",
                    p.name
                )));
            }
        }
        other => {
            return Err(ConfigError::new(format!(
                "provider '{}' base_url has unsupported scheme '{other}'",
                p.name
            )));
        }
    }

    let trimmed_path = parsed.path().trim_end_matches('/');
    if trimmed_path.is_empty() {
        return Err(ConfigError::new(format!(
            "provider '{}' base_url '{}' must include the protocol root path segment (e.g. /v1)",
            p.name, p.base_url
        )));
    }
    for forbidden_suffix in [
        "/responses",
        "/messages",
        "/chat/completions",
        "/count_tokens",
        "/models",
    ] {
        if trimmed_path.ends_with(forbidden_suffix) {
            return Err(ConfigError::new(format!(
                "provider '{}' base_url '{}' should be the protocol root (e.g. .../v1), not a full endpoint ending in '{forbidden_suffix}'",
                p.name, p.base_url
            )));
        }
    }
    Ok(())
}

const MIN_NON_LOOPBACK_TOKEN_LEN: usize = 24;
const WEAK_TOKEN_MARKERS: &[&str] = &[
    "changeme",
    "replace-me",
    "replace_me",
    "your-token",
    "your_token",
    "example-token",
    "local-token",
    "test-token",
    "dev-token",
    "demo-token",
    "password",
    "1234567890",
];

fn validate_strong_non_loopback_token(raw: &str, env_name: &str) -> Result<(), ConfigError> {
    let trimmed = raw.trim();
    if trimmed.len() < MIN_NON_LOOPBACK_TOKEN_LEN {
        return Err(ConfigError::new(format!(
            "secret '{env_name}' is too short for non-loopback binding (minimum {MIN_NON_LOOPBACK_TOKEN_LEN} characters; generate one with e.g. `openssl rand -hex 24`)"
        )));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(ConfigError::new(format!(
            "secret '{env_name}' must not contain whitespace when binding a non-loopback interface"
        )));
    }
    let distinct: HashSet<char> = trimmed.chars().collect();
    if distinct.len() < 6 {
        return Err(ConfigError::new(format!(
            "secret '{env_name}' has too little character variety for non-loopback binding (generate a random token with e.g. `openssl rand -hex 24`)"
        )));
    }
    let lower = trimmed.to_ascii_lowercase();
    if WEAK_TOKEN_MARKERS.iter().any(|m| lower.contains(m)) {
        return Err(ConfigError::new(format!(
            "secret '{env_name}' appears to be a weak placeholder; generate a random token before binding a non-loopback interface"
        )));
    }
    Ok(())
}

fn is_loopback_host(host: &str) -> bool {
    let unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    if unbracketed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    match unbracketed.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback(),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MapSecretProvider;

    fn valid_toml() -> &'static str {
        r#"
[server]
listen = "127.0.0.1:8787"
token_env = "ROUTER_LOCAL_TOKEN"
responses = true
messages = true

[[providers]]
name = "mock-resp"
base_url = "http://127.0.0.1:18787/v1"
protocol = "responses"
api_key_env = "MOCK_KEY"
allow_insecure_loopback = true

[[providers]]
name = "mock-msg"
base_url = "https://api.example.com/v1"
protocol = "messages"
api_key_env = "MSG_KEY"

[[models]]
provider = "mock-resp"
id = "flash-resp"
tier = "flash"
context_window = 128000
max_output_tokens = 8192
input_price_per_million_usd = 0.1
output_price_per_million_usd = 0.4
[models.capabilities]
text = true
function_tools = true

[[models]]
provider = "mock-msg"
id = "flagship-msg"
tier = "flagship"
context_window = 200000
max_output_tokens = 16384
[models.capabilities]
text = true
function_tools = true
images = true
"#
    }

    #[test]
    fn rejects_non_loopback_listen() {
        let raw = valid_toml().replace("127.0.0.1:8787", "0.0.0.0:8787");
        let cfg = Config::from_toml_str(&raw).unwrap();
        assert!(cfg.validate_structure().is_err());
    }

    #[test]
    fn allows_non_loopback_only_with_opt_in_and_strong_token() {
        let raw = valid_toml().replace(
            "listen = \"127.0.0.1:8787\"",
            "listen = \"0.0.0.0:8787\"\nallow_non_loopback = true",
        );
        let cfg = Config::from_toml_str(&raw).unwrap();
        let warnings = cfg.validate_structure().expect("opt-in non-loopback valid");
        assert!(
            warnings.iter().any(|w| w.contains("non-loopback")),
            "expected non-loopback security warning: {warnings:?}"
        );

        let make_map = |tok: &str| {
            let mut map = MapSecretProvider::default();
            map.insert("ROUTER_LOCAL_TOKEN", tok);
            map.insert("MOCK_KEY", "key-1");
            map.insert("MSG_KEY", "key-2");
            map
        };

        // Weak tokens must be rejected
        for weak in [
            "too-short",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "changeme-please-replace-123456",
            "my-local-token-with-spaces 12345",
        ] {
            let err = cfg
                .resolve_secrets_with(&make_map(weak))
                .expect_err("weak token must fail for non-loopback");
            assert!(
                !err.message.contains(weak),
                "error must never echo secret value"
            );
        }

        // High-entropy random token succeeds
        let resolved = cfg
            .resolve_secrets_with(&make_map("rc_9f8e7d6c5b4a3210fedcba9876543210"))
            .expect("strong token accepted");
        assert_eq!(
            resolved.local_token.expose(),
            "rc_9f8e7d6c5b4a3210fedcba9876543210"
        );
    }

    #[test]
    fn rejects_http_non_loopback_even_if_flag_set() {
        let raw = valid_toml().replace("https://api.example.com/v1", "http://api.example.com/v1");
        let cfg = Config::from_toml_str(&raw).unwrap();
        assert!(cfg.validate_structure().is_err());
    }

    #[test]
    fn rejects_full_endpoint_url() {
        let raw = valid_toml().replace(
            "https://api.example.com/v1",
            "https://api.example.com/v1/messages",
        );
        let cfg = Config::from_toml_str(&raw).unwrap();
        assert!(cfg.validate_structure().is_err());
    }

    #[test]
    fn secret_string_redacts_debug_and_display() {
        let s = SecretString::new("super-secret-key-123");
        assert_eq!(format!("{s:?}"), "[REDACTED]");
        assert_eq!(format!("{s}"), "[REDACTED]");
        assert_eq!(s.expose(), "super-secret-key-123");
    }

    #[test]
    fn valid_config_reports_single_tier_warnings() {
        let cfg = Config::from_toml_str(valid_toml()).unwrap();
        let warnings = cfg.validate_structure().unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("entry 'responses'"), "{warnings:?}");
        assert_eq!(
            cfg.available_aliases(),
            vec![ModelAlias::Auto, ModelAlias::Fast, ModelAlias::Strong]
        );
    }

    /// 未知字段：顶层与 provider/model 条目容忍并报告；[server] 仍严格。
    #[test]
    fn unknown_keys_are_tolerated_and_reported() {
        // 顶层未知键必须放在任何表之前；provider 条目内的未知键随条目一起解析。
        let with_top_level = format!("future_top_level = 1\n{}", valid_toml());
        let with_provider_key = valid_toml().replace(
            "[[providers]]\nname = \"mock-resp\"",
            "[[providers]]\nfuture_provider_key = true\nname = \"mock-resp\"",
        );
        for raw in [with_top_level, with_provider_key] {
            let (cfg, ignored) = Config::parse(&raw).expect("forward-compatible config must load");
            assert_eq!(cfg.providers.len(), 2);
            assert!(
                ignored
                    .iter()
                    .any(|p| p.contains("future_top_level") || p.contains("future_provider_key")),
                "{ignored:?}"
            );
        }

        // [server] 小结构仍然严格：拼错字段会整份失败。
        let strict = valid_toml().replace("responses = true", "respones = true");
        assert!(Config::from_toml_str(&strict).is_err());
    }

    /// 旧键 `max_retries` 继续可用，新键 `max_connect_retries` 为准。
    #[test]
    fn legacy_max_retries_key_still_loads() {
        let legacy = format!("{}[routing]\nmax_retries = 3\n", valid_toml());
        let cfg = Config::from_toml_str(&legacy).unwrap();
        assert_eq!(cfg.routing.difficulty_policy, DifficultyPolicy::Balanced);
        assert_eq!(cfg.routing.max_connect_retries, 3);

        let modern = format!(
            "{}[routing]\nmax_connect_retries = 2\ndifficulty_policy = \"cost_first\"\n",
            valid_toml()
        );
        let cfg = Config::from_toml_str(&modern).unwrap();
        assert_eq!(cfg.routing.max_connect_retries, 2);
        assert_eq!(cfg.routing.difficulty_policy, DifficultyPolicy::CostFirst);
    }

    #[test]
    fn resolves_aliases_with_map_and_policy() {
        let mut r = RoutingConfig::default();
        assert_eq!(r.resolve_model_alias("auto"), Some(ModelAlias::Auto));
        assert_eq!(r.resolve_model_alias("gpt-4o-mini"), None);

        r.model_alias_map
            .insert("gpt-4o-mini".into(), ModelAlias::Fast);
        assert_eq!(r.resolve_model_alias("gpt-4o-mini"), Some(ModelAlias::Fast));

        r.unrecognized_model_policy = UnrecognizedModelPolicy::MapToAuto;
        assert_eq!(
            r.resolve_model_alias("claude-3-7-sonnet-20250219"),
            Some(ModelAlias::Auto)
        );
    }

    #[test]
    fn resolves_secrets_via_custom_provider() {
        let cfg = Config::from_toml_str(valid_toml()).unwrap();
        let mut map = MapSecretProvider::default();
        map.insert("ROUTER_LOCAL_TOKEN", "tok-1");
        map.insert("MOCK_KEY", "key-1");
        map.insert("MSG_KEY", "key-2");

        let resolved = cfg.resolve_secrets_with(&map).unwrap();
        assert_eq!(resolved.local_token.expose(), "tok-1");
        assert_eq!(resolved.provider_keys["mock-resp"].expose(), "key-1");
        assert_eq!(resolved.provider_keys["mock-msg"].expose(), "key-2");
    }
}
