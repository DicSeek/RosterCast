use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::{Config, ConfigError, ModelAlias, Protocol};

pub const MAX_ROUTE_ID_BYTES: usize = 64;
pub const MAX_ROUTE_RULES: usize = 64;
pub const MAX_ROUTE_FALLBACKS: usize = 8;
pub const MAX_ROUTE_CONDITIONS: usize = 16;
pub const MAX_ROUTE_KEYWORDS: usize = 64;
pub const MAX_ROUTE_KEYWORD_CHARS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteDifficulty {
    Simple,
    Complex,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteMember {
    pub provider: String,
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteMatchMode {
    Any,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteNoMatch {
    Default,
    Reject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum RouteCondition {
    Keywords {
        keywords: Vec<String>,
    },
    HasImages,
    /// Inclusive Unicode character bounds on the latest user text only.
    InputLength {
        #[serde(default)]
        min: Option<u64>,
        #[serde(default)]
        max: Option<u64>,
    },
    ToolError,
    StructuredOutput,
    Difficulty {
        difficulty: RouteDifficulty,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteRule {
    pub id: String,
    pub name: String,
    pub match_mode: RouteMatchMode,
    pub conditions: Vec<RouteCondition>,
    pub target: RouteMember,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_members: Vec<RouteMember>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClassifierMode {
    #[default]
    AfterRules,
    BeforeRules,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClassifierFallback {
    #[default]
    FallbackToRulesOrDefault,
    Reject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteClassifierConfig {
    #[serde(default)]
    pub enabled: bool,
    pub model: RouteMember,
    #[serde(default)]
    pub mode: ClassifierMode,
    #[serde(default = "default_classifier_timeout")]
    pub timeout_ms: u64,
    #[serde(default = "default_classifier_input_chars")]
    pub max_input_chars: usize,
    #[serde(default)]
    pub on_error: ClassifierFallback,
    #[serde(default = "default_include_responsibilities")]
    pub include_member_responsibilities: bool,
}

fn default_classifier_timeout() -> u64 {
    3000
}

fn default_classifier_input_chars() -> usize {
    2000
}

fn default_include_responsibilities() -> bool {
    true
}

/// Never consulted by the deterministic selector; only sent to an explicitly
/// enabled runtime classifier when include_member_responsibilities is true.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberResponsibility {
    pub member: RouteMember,
    pub responsibility: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteGroup {
    pub id: String,
    pub name: String,
    /// User-authored prose is stored verbatim; it is never a routing signal.
    pub description: String,
    pub enabled: bool,
    pub members: Vec<RouteMember>,
    pub rules: Vec<RouteRule>,
    pub default_member: RouteMember,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub default_fallbacks: Vec<RouteMember>,
    #[serde(default)]
    pub allow_member_fallback: bool,
    pub on_no_match: RouteNoMatch,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub member_responsibilities: Vec<MemberResponsibility>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classifier: Option<RouteClassifierConfig>,
}

impl RouteGroup {
    pub fn external_model(&self) -> String {
        format!("route/{}", self.id)
    }

    pub fn contains_member(&self, provider: &str, id: &str) -> bool {
        self.members
            .iter()
            .any(|member| member.provider == provider && member.id == id)
    }
}

impl Config {
    /// Includes disabled groups so requests reject explicitly instead of
    /// falling through to unrecognized_model_policy and the legacy tier path.
    pub fn route_group_for_model(&self, requested_model: &str) -> Option<&RouteGroup> {
        let id = requested_model.trim().strip_prefix("route/")?;
        self.route_groups.iter().find(|group| group.id == id)
    }

    /// Auto is an internal placeholder for a known group only. Callers must
    /// pass the original name to a `select_*_for_model` selector afterwards.
    pub fn resolve_request_alias(&self, requested_model: &str) -> Option<ModelAlias> {
        if self.route_group_for_model(requested_model).is_some() {
            Some(ModelAlias::Auto)
        } else {
            self.routing.resolve_model_alias(requested_model)
        }
    }

    pub fn available_route_group_models(&self) -> Vec<String> {
        self.route_groups
            .iter()
            .filter(|group| group.enabled)
            .map(RouteGroup::external_model)
            .collect()
    }

    /// Also used just before a runtime call to defend programmatically built
    /// configs. Even disabled classifiers must reference a safe, text-capable model.
    pub(crate) fn validate_route_classifier(
        &self,
        classifier: &RouteClassifierConfig,
    ) -> Result<(), ConfigError> {
        let fail = ConfigError::new;
        if !(500..=15000).contains(&classifier.timeout_ms) {
            return Err(fail("classifier timeout_ms must be in 500..=15000"));
        }
        if !(200..=8000).contains(&classifier.max_input_chars) {
            return Err(fail("classifier max_input_chars must be in 200..=8000"));
        }
        let model = self
            .models
            .iter()
            .find(|model| {
                model.provider == classifier.model.provider && model.id == classifier.model.id
            })
            .ok_or_else(|| fail("classifier must reference a configured text model"))?;
        if !model.capabilities.text || model.max_output_tokens == 0 {
            return Err(fail(
                "classifier requires text capability and output tokens",
            ));
        }
        let provider = self
            .provider_by_name(&model.provider)
            .ok_or_else(|| fail("classifier provider is not configured"))?;
        super::validate_base_url(provider)?;
        let url = url::Url::parse(&provider.base_url)
            .map_err(|_| fail("classifier provider URL is invalid"))?;
        let listen: std::net::SocketAddr = self
            .server
            .listen
            .parse()
            .map_err(|_| fail("classifier requires a valid gateway listen address"))?;
        let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
        let loopback = host.eq_ignore_ascii_case("localhost")
            || host.parse::<std::net::IpAddr>().is_ok_and(|ip| match ip {
                std::net::IpAddr::V4(ip) => ip.is_loopback(),
                std::net::IpAddr::V6(ip) => {
                    ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback())
                }
            });
        if loopback && url.port_or_known_default() == Some(listen.port()) {
            return Err(fail(
                "classifier provider must not point to the gateway's own listener",
            ));
        }
        Ok(())
    }

    pub(super) fn validate_route_groups(
        &self,
        warnings: &mut Vec<String>,
    ) -> Result<(), ConfigError> {
        let mut group_ids = HashSet::new();
        for group in &self.route_groups {
            validate_id(&group.id, "route group")?;
            if !group_ids.insert(group.id.as_str()) {
                return Err(ConfigError::new(format!(
                    "duplicate route group id '{}'",
                    group.id
                )));
            }
            let fail =
                |message: &str| ConfigError::new(format!("route group '{}': {message}", group.id));
            if group.name.trim().is_empty() {
                return Err(fail("name must not be empty"));
            }
            if let Some(classifier) = &group.classifier {
                self.validate_route_classifier(classifier)
                    .map_err(|error| fail(&error.to_string()))?;
            }
            let external_model = group.external_model();
            if self
                .routing
                .model_alias_map
                .keys()
                .any(|key| key.trim() == external_model)
            {
                return Err(fail(
                    "external model conflicts with routing.model_alias_map",
                ));
            }
            if group.members.len() < 2 {
                return Err(fail("at least two members are required"));
            }
            let mut members = HashSet::new();
            for member in &group.members {
                if !members.insert(member) {
                    return Err(fail("duplicate member provider+id"));
                }
                if !self
                    .models
                    .iter()
                    .any(|model| model.provider == member.provider && model.id == member.id)
                {
                    return Err(fail(
                        "member provider+id does not reference a configured model",
                    ));
                }
                // Reuse the currently supported ingress reachability: Messages
                // and Chat can bridge either wire; Responses cannot use Messages.
                if self.server.responses
                    && self
                        .provider_by_name(&member.provider)
                        .is_some_and(|provider| provider.protocol != Protocol::Responses)
                {
                    warnings.push(format!(
                        "route group '{}' member '{}/{}' cannot serve /v1/responses; selecting it there will return unsupported_protocol",
                        group.id, member.provider, member.id
                    ));
                }
                if self.server.chat_enabled()
                    && self
                        .provider_by_name(&member.provider)
                        .is_some_and(|provider| provider.protocol != Protocol::Responses)
                {
                    warnings.push(format!(
                        "route group '{}' member '{}/{}' cannot serve Chat structured output; selecting it for that signal will return unsupported_protocol",
                        group.id, member.provider, member.id
                    ));
                }
            }
            let mut described = HashSet::new();
            for role in &group.member_responsibilities {
                if !members.contains(&role.member) || !described.insert(&role.member) {
                    return Err(fail(
                        "responsibilities must reference distinct group members",
                    ));
                }
                if role.responsibility.trim().is_empty()
                    || role.responsibility.chars().count() > 2000
                {
                    return Err(fail("responsibilities must contain 1..=2000 characters"));
                }
            }
            if !members.contains(&group.default_member) {
                return Err(fail("default_member must belong to members"));
            }
            let validate_fallbacks = |fallbacks: &[RouteMember], primary: &RouteMember| {
                if fallbacks.len() > MAX_ROUTE_FALLBACKS {
                    return Err(fail("each fallback list allows at most 8 members"));
                }
                let mut seen = HashSet::new();
                for member in fallbacks {
                    if !members.contains(member) {
                        return Err(fail("fallback member must belong to members"));
                    }
                    if member == primary {
                        return Err(fail(
                            "fallback member must not reference its primary target",
                        ));
                    }
                    if !seen.insert(member) {
                        return Err(fail("duplicate fallback member"));
                    }
                }
                Ok(())
            };
            validate_fallbacks(&group.default_fallbacks, &group.default_member)?;
            if group.rules.len() > MAX_ROUTE_RULES {
                return Err(fail("too many rules (maximum 64)"));
            }
            let mut rule_ids = HashSet::new();
            for rule in &group.rules {
                validate_id(&rule.id, "route rule")?;
                if !rule_ids.insert(rule.id.as_str()) {
                    return Err(fail("duplicate rule id"));
                }
                if rule.name.trim().is_empty() {
                    return Err(fail("rule name must not be empty"));
                }
                if !members.contains(&rule.target) {
                    return Err(fail("rule target must belong to members"));
                }
                validate_fallbacks(&rule.fallback_members, &rule.target)?;
                if rule.conditions.is_empty() || rule.conditions.len() > MAX_ROUTE_CONDITIONS {
                    return Err(fail("each rule requires 1..=16 conditions"));
                }
                for condition in &rule.conditions {
                    match condition {
                        RouteCondition::Keywords { keywords } => {
                            if keywords.is_empty() || keywords.len() > MAX_ROUTE_KEYWORDS {
                                return Err(fail("keyword conditions require 1..=64 keywords"));
                            }
                            if keywords.iter().any(|keyword| {
                                keyword.trim().is_empty()
                                    || keyword.chars().count() > MAX_ROUTE_KEYWORD_CHARS
                            }) {
                                return Err(fail(
                                    "keywords must be nonempty and at most 256 characters",
                                ));
                            }
                        }
                        RouteCondition::InputLength { min, max } => {
                            if min.is_none() && max.is_none() {
                                return Err(fail("input_length requires a min or max bound"));
                            }
                            if matches!((min, max), (Some(min), Some(max)) if min > max) {
                                return Err(fail("input_length min must not exceed max"));
                            }
                        }
                        RouteCondition::HasImages
                        | RouteCondition::ToolError
                        | RouteCondition::StructuredOutput
                        | RouteCondition::Difficulty { .. } => {}
                    }
                }
            }
        }
        Ok(())
    }
}

fn validate_id(id: &str, kind: &str) -> Result<(), ConfigError> {
    if id.is_empty()
        || id.len() > MAX_ROUTE_ID_BYTES
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Err(ConfigError::new(format!(
            "{kind} id must contain 1..=64 lowercase letters, digits or hyphens"
        )));
    }
    Ok(())
}
