//! Draft generation is a control-plane operation. It never routes conversation
//! traffic, records telemetry, persists a draft, or reloads the gateway.
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use router_core::config::{
    validate_base_url, Config, Protocol, ResolvedSecrets, RouteGroup, RouteMember, SecretString,
    MAX_ROUTE_FALLBACKS,
};
use router_core::secrets::SecretProvider;
use router_core::upstream::client::{UpstreamCallError, UpstreamClient};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::State;

use super::DesktopState;

mod hybrid;

const MAX_DESCRIPTION_CHARS: usize = 8_000;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const GENERATION_TIMEOUT: Duration = Duration::from_secs(300);

// No Debug on objects holding user prose or raw upstream output.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiRouteDraftRequest {
    pub description: String,
    pub members: Vec<RouteMember>,
    pub orchestrator: RouteMember,
    pub current_group: RouteGroup,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiRouteDraftResponse {
    pub group: RouteGroup,
    pub warnings: Vec<String>,
}

#[tauri::command]
pub async fn generate_route_group_draft(
    state: State<'_, DesktopState>,
    request: AiRouteDraftRequest,
) -> Result<AiRouteDraftResponse, String> {
    let config = state.controller.config_snapshot();
    generate_route_group_draft_with_config(&config, state.secrets.as_ref(), request).await
}

pub(crate) async fn generate_route_group_draft_with_config(
    config: &Config,
    secrets: &dyn SecretProvider,
    request: AiRouteDraftRequest,
) -> Result<AiRouteDraftResponse, String> {
    validate_request(config, &request)?;
    let model = config
        .models
        .iter()
        .find(|model| {
            model.provider == request.orchestrator.provider && model.id == request.orchestrator.id
        })
        .ok_or("编排助手必须是一个已配置模型")?;
    if !model.capabilities.text || model.max_output_tokens == 0 {
        return Err("编排助手需要文本能力与有效输出额度配置".into());
    }
    let provider = config
        .provider_by_name(&model.provider)
        .ok_or("编排助手供应商未配置")?;
    validate_base_url(provider).map_err(|e| e.to_string())?;
    let key = secrets
        .get_secret_with_source(&provider.api_key_env, provider.secret_source)
        .ok_or("未找到编排助手的密钥，请先配置凭据库/所选凭据来源")?;
    let resolved = ResolvedSecrets {
        local_token: SecretString::new("unused-for-control-plane"),
        provider_keys: HashMap::from([(provider.name.clone(), key)]),
    };
    // Explicit allowlist: no URLs, keys, prices, other models, previews, real
    // conversations, system prompts or previous response IDs can enter this body.
    let prompt = build_prompt(config, &request);
    let instruction = hybrid::INSTRUCTION;
    // Respect the configured model budget, including reasoning tokens.
    let tokens = model.max_output_tokens;
    let (endpoint, body) = match provider.protocol {
        Protocol::Responses => (
            "/responses",
            json!({
                "model":model.id,"instructions":instruction,"input":prompt,
                "max_output_tokens":tokens,"store":false,"stream":false,
                "text":{"format":{"type":"json_object"}}
            }),
        ),
        Protocol::Messages => (
            "/messages",
            json!({
                "model":model.id,"system":instruction,
                "messages":[{"role":"user","content":prompt}],
                "max_tokens":tokens,"stream":false
            }),
        ),
    };
    let mut headers = reqwest::header::HeaderMap::new();
    if provider.protocol == Protocol::Messages && provider.default_anthropic_version.is_none() {
        headers.insert(
            "anthropic-version",
            reqwest::header::HeaderValue::from_static("2023-06-01"),
        );
    }
    let mut client = UpstreamClient::new(config).map_err(|_| "初始化编排助手客户端失败")?;
    let timeout =
        Duration::from_millis(config.server.request_timeout_ms.max(1)).min(GENERATION_TIMEOUT);
    // stream:false can withhold headers until the entire JSON is generated.
    // Do not inherit the gateway's (normally 30s) streaming first-byte limit.
    client.first_byte_timeout = timeout;
    // One deadline covers connection + headers + entire body; no automatic retry
    // (the provider may have accepted and billed even if the response is lost).
    let bytes = tokio::time::timeout(timeout, async {
        let response = client
            .post_json(
                provider,
                &resolved,
                endpoint,
                None,
                &headers,
                serde_json::to_vec(&body).map_err(|_| "构造 AI 请求失败".to_string())?,
            )
            .await
            .map_err(map_upstream_error)?;
        if !response.status().is_success() {
            // Never include upstream error bodies: they may echo the description.
            return Err(format!(
                "编排助手上游返回 HTTP {}（响应正文不记录）",
                response.status().as_u16()
            ));
        }
        UpstreamClient::read_body_limited(response, MAX_RESPONSE_BYTES, timeout)
            .await
            .map_err(|error| {
                if error.contains("size limit") {
                    "编排助手响应超过 1 MiB 限制".into()
                } else if error.contains("timed out") {
                    "读取编排助手响应超时".into()
                } else {
                    "读取编排助手响应失败".into()
                }
            })
    })
    .await
    .map_err(|_| "请求编排助手超时（最多等待 5 分钟；已终止，未自动重试）".to_string())??;
    let envelope: Value =
        serde_json::from_slice(&bytes).map_err(|_| "编排助手上游响应不是有效 JSON".to_string())?;
    let text = extract_output_text(&envelope, provider.protocol)?;
    hybrid::finalize(config, &request, parse_json_content(&text)?)
}

fn parse_json_content<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, String> {
    let trimmed = text.trim();
    // Only an entire, single outer Markdown block is tolerated. Do not search
    // for JSON inside prose, strip nested fences, or guess at broken JSON.
    let json = trimmed
        .strip_prefix("```json\r\n")
        .or_else(|| trimmed.strip_prefix("```json\n"))
        .or_else(|| trimmed.strip_prefix("```\r\n"))
        .or_else(|| trimmed.strip_prefix("```\n"))
        .and_then(|body| {
            body.strip_suffix("\n```")
                .or_else(|| body.strip_suffix("\r\n```"))
        })
        .map(str::trim)
        .unwrap_or(trimmed);
    serde_json::from_str(json).map_err(|error| {
        // serde Display may echo arbitrary values or unknown field names. Report
        // location/category only; never send raw prose to a log/diagnostic path.
        let reason = match error.classify() {
            serde_json::error::Category::Data => "字段缺失、类型不符、未知字段或不支持的条件类型",
            serde_json::error::Category::Eof => "JSON 不完整",
            _ => "不是合法 JSON（只接受单层最外侧代码围栏，不接受附加说明）",
        };
        format!(
            "AI 草案 JSON 解析失败：{reason}，行 {}，列 {}",
            error.line(),
            error.column()
        )
    })
}

fn validate_request(config: &Config, request: &AiRouteDraftRequest) -> Result<(), String> {
    let id = &request.current_group.id;
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Err("组 ID 必须为 1-64 个小写字母、数字或连字符，请先修正后再生成草案".into());
    }
    if request.description.trim().is_empty()
        || request.description.chars().count() > MAX_DESCRIPTION_CHARS
    {
        return Err("请填写 1..=8000 字符的自然语言规则描述".into());
    }
    if request.members.len() < 2 {
        return Err("至少选择两个已配置成员模型".into());
    }
    let mut seen = HashSet::new();
    for member in &request.members {
        if !seen.insert(member)
            || !config
                .models
                .iter()
                .any(|m| m.provider == member.provider && m.id == member.id)
        {
            return Err("所选成员必须是互不重复的已配置模型".into());
        }
    }
    // Current rules are untrusted IPC input too. A stale removed member is not
    // sent: require the form to repair existing references before generating.
    if request
        .current_group
        .hard_rules
        .iter()
        .any(|r| !seen.contains(&r.target) || r.fallback_members.iter().any(|m| !seen.contains(m)))
        || request
            .current_group
            .default_fallbacks
            .iter()
            .any(|m| !seen.contains(m))
        || ((!request.current_group.hard_rules.is_empty()
            || !request.current_group.roles.is_empty())
            && !seen.contains(&request.current_group.default_member))
    {
        return Err("当前规则/默认成员引用了未选中的模型，请先在表单中修正".into());
    }
    hybrid::validate_request_structure(config, request)?;
    Ok(())
}

fn map_upstream_error(error: UpstreamCallError) -> String {
    match error {
        UpstreamCallError::ConnectUnaccepted(_) => "无法连接到编排助手上游".into(),
        UpstreamCallError::Timeout(_) => "请求编排助手上游超时".into(),
        UpstreamCallError::RedirectBlocked => "编排助手上游重定向已被拦截".into(),
        UpstreamCallError::Transport(_) => "请求编排助手上游失败".into(),
    }
}

pub(super) fn extract_output_text(response: &Value, protocol: Protocol) -> Result<String, String> {
    let mut text = String::new();
    match protocol {
        Protocol::Responses => {
            if response.get("status").and_then(Value::as_str) != Some("completed") {
                return Err("编排助手响应未完成或被截断，未生成草案".into());
            }
            for item in response
                .get("output")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if item["type"] != "message" {
                    continue;
                }
                for part in item
                    .get("content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if part["type"] == "output_text" {
                        if let Some(value) = part["text"].as_str() {
                            text.push_str(value);
                        }
                    }
                }
            }
        }
        Protocol::Messages => {
            if response["stop_reason"] != "end_turn" {
                return Err("编排助手响应未完成、被截断或未返回纯文本，未生成草案".into());
            }
            for part in response
                .get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if part["type"] == "text" {
                    if let Some(value) = part["text"].as_str() {
                        text.push_str(value);
                    }
                }
            }
        }
    }
    if text.trim().is_empty() {
        return Err("编排助手响应中没有 JSON 文本".into());
    }
    Ok(text)
}

fn initial_default(request: &AiRouteDraftRequest) -> &RouteMember {
    if request
        .members
        .contains(&request.current_group.default_member)
    {
        &request.current_group.default_member
    } else {
        // validate_request only permits a stale default for an empty-rule group.
        &request.members[0]
    }
}

fn build_prompt(config: &Config, request: &AiRouteDraftRequest) -> String {
    let members: Vec<Value> = request
        .members
        .iter()
        .filter_map(|member| {
            let model = config
                .models
                .iter()
                .find(|m| m.provider == member.provider && m.id == member.id)?;
            let provider = config.provider_by_name(&model.provider)?;
            Some(json!({"provider":model.provider,"id":model.id,"protocol":provider.protocol,
            "tier":model.tier,"capabilities":model.capabilities,"context_window":model.context_window,
            "max_output_tokens":model.max_output_tokens}))
        })
        .collect();
    hybrid::prompt(request, &members)
}

#[cfg(test)]
mod tests;
