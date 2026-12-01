//! Draft generation is a control-plane operation. It never routes conversation
//! traffic, records telemetry, persists a draft, or reloads the gateway.
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use router_core::config::{
    validate_base_url, Config, MemberResponsibility, Protocol, ResolvedSecrets, RouteGroup,
    RouteMember, SecretString, MAX_ROUTE_CONDITIONS, MAX_ROUTE_FALLBACKS, MAX_ROUTE_KEYWORDS,
    MAX_ROUTE_KEYWORD_CHARS, MAX_ROUTE_RULES,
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

/// Only the rule content is AI-owned, never identity, membership, enabled state
/// or description. All conditions/targets use the first-round strict types.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftContent {
    rules: Vec<router_core::config::RouteRule>,
    default_member: RouteMember,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    default_fallbacks: Vec<RouteMember>,
    on_no_match: router_core::config::RouteNoMatch,
    member_responsibilities: Vec<MemberResponsibility>,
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
    let instruction = if request.current_group.strategy
        == router_core::config::RouteGroupStrategy::HybridV1
    {
        hybrid::INSTRUCTION
    } else {
        "你是路由规则编排助手。只返回一个符合所给结构的 JSON 对象，不返回 Markdown、代码围栏或额外字段。成员只能使用用户给定的 provider/id。规则数组的顺序就是优先级（从高到低）。职责仅为说明，不是运行时语义分类。不能表达的意图请用明确关键词近似，不得编造条件类型。"
    };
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
    if request.current_group.strategy == router_core::config::RouteGroupStrategy::HybridV1 {
        hybrid::finalize(config, &request, parse_json_content(&text)?)
    } else {
        let content = parse_draft_content(&text)?;
        finalize_draft(config, &request, content)
    }
}

fn parse_draft_content(text: &str) -> Result<DraftContent, String> {
    parse_json_content(text)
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
        .rules
        .iter()
        .any(|r| !seen.contains(&r.target) || r.fallback_members.iter().any(|m| !seen.contains(m)))
        || request
            .current_group
            .default_fallbacks
            .iter()
            .any(|m| !seen.contains(m))
        || (!request.current_group.rules.is_empty()
            && !seen.contains(&request.current_group.default_member))
    {
        return Err("当前规则/默认成员引用了未选中的模型，请先在表单中修正".into());
    }
    if request.current_group.strategy == router_core::config::RouteGroupStrategy::HybridV1 {
        hybrid::validate_request_structure(config, request)?;
    }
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

fn finalize_draft(
    config: &Config,
    request: &AiRouteDraftRequest,
    content: DraftContent,
) -> Result<AiRouteDraftResponse, String> {
    let mut group = request.current_group.clone();
    group.members = request.members.clone();
    group.description = request.description.clone();
    group.rules = content.rules;
    group.default_member = content.default_member;
    group.default_fallbacks = content.default_fallbacks;
    group.on_no_match = content.on_no_match;
    group.member_responsibilities = Vec::new();

    // Validate every original rule before dropping fabricated targets, so an AI
    // cannot bypass the first-round caps by mixing invalid targets into 65 rules.
    if group.default_fallbacks.len() > MAX_ROUTE_FALLBACKS
        || group
            .rules
            .iter()
            .any(|rule| rule.fallback_members.len() > MAX_ROUTE_FALLBACKS)
    {
        return Err("AI 草案每条备选列表最多 8 个成员".into());
    }
    let mut shape = group.clone();
    shape.default_member = request.members[0].clone();
    shape.default_fallbacks.clear();
    for rule in &mut shape.rules {
        rule.target = request.members[0].clone();
        rule.fallback_members.clear();
    }
    let mut candidate = config.clone();
    candidate.route_groups = vec![shape];
    candidate
        .validate_structure()
        .map_err(|_| "AI 草案未通过规则校验（字段、条件或成员不合法；不回显正文）".to_string())?;

    let selected: HashSet<_> = request.members.iter().collect();
    let mut warnings = Vec::new();
    let mut discarded = 0;
    group.rules.retain(|rule| {
        let keep = selected.contains(&rule.target);
        if !keep {
            discarded += 1;
        }
        keep
    });
    if discarded > 0 {
        warnings.push(format!(
            "已丢弃 {discarded} 条引用编造/未选定成员的规则；请检查缺失的职责与规则"
        ));
    }
    if !selected.contains(&group.default_member) {
        // A fabricated or stale default is replaced with the selected current
        // default (or the first selected member for an empty-rule group).
        let fallback = initial_default(request);
        warnings.push(format!(
            "已丢弃 AI 编造/未选定的默认成员，使用生成前的有效基线：{}/{}",
            fallback.provider, fallback.id
        ));
        group.default_member = fallback.clone();
    }
    let mut discarded_fallbacks = 0;
    for fallbacks in std::iter::once(&mut group.default_fallbacks).chain(
        group
            .rules
            .iter_mut()
            .map(|rule| &mut rule.fallback_members),
    ) {
        fallbacks.retain(|member| {
            let keep = selected.contains(member);
            if !keep {
                discarded_fallbacks += 1;
            }
            keep
        });
    }
    if discarded_fallbacks > 0 {
        warnings.push(format!(
            "已丢弃 {discarded_fallbacks} 个编造/未选定的备选成员"
        ));
    }
    let mut described = HashSet::new();
    for role in content.member_responsibilities {
        if !selected.contains(&role.member) {
            warnings.push("已丢弃编造/未选定成员的职责说明".into());
            continue;
        }
        if !described.insert(role.member.clone()) {
            return Err("AI 草案包含重复成员职责，未做自动修补".into());
        }
        group.member_responsibilities.push(role);
    }
    let missing: Vec<_> = request
        .members
        .iter()
        .filter(|member| !described.contains(*member))
        .map(|member| format!("{}/{}", member.provider, member.id))
        .collect();
    if !missing.is_empty() {
        warnings.push(format!(
            "AI 未提供以下成员的职责说明，请在采用后手动补充：{}",
            missing.join("、")
        ));
    }
    candidate.route_groups = vec![group.clone()];
    warnings.extend(
        candidate.validate_structure().map_err(|_| {
            "AI 草案未通过规则校验（字段、条件或成员不合法；不回显正文）".to_string()
        })?,
    );
    Ok(AiRouteDraftResponse { group, warnings })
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
    let group = &request.current_group;
    if group.strategy == router_core::config::RouteGroupStrategy::HybridV1 {
        return hybrid::prompt(request, &members);
    }
    let input = json!({
        "description":request.description,"members":members,
        "current_rules":{"rules":group.rules,"default_member":initial_default(request),"default_fallbacks":group.default_fallbacks,"on_no_match":group.on_no_match}
    });
    let generation_mode = if group.rules.is_empty() {
        "这是首次生成：当前没有规则，请根据描述从零生成草案。"
    } else {
        "保留与描述无关的当前规则，只修改描述要求的部分。"
    };
    format!(
        "只生成 JSON 草案。输入数据：\n{}\n输出结构（示例字段必填；另允许每条规则添加可选 fallback_members 数组、顶层添加可选 default_fallbacks 数组，缺省为空；每条备选最多 8 个，只能引用组内成员，不能重复或包含对应主目标，顺序即尝试顺序；不得输出 allow_member_fallback 或其它额外字段）：{{\"rules\":[{{\"id\":\"translation\",\"name\":\"翻译\",\"match_mode\":\"any\",\"conditions\":[{{\"type\":\"keywords\",\"keywords\":[\"翻译\",\"translate\"]}}],\"target\":{{\"provider\":\"从成员中选\",\"id\":\"从成员中选\"}}}}],\"default_member\":{{\"provider\":\"从成员中选\",\"id\":\"从成员中选\"}},\"on_no_match\":\"default\",\"member_responsibilities\":[{{\"member\":{{\"provider\":\"从成员中选\",\"id\":\"从成员中选\"}},\"responsibility\":\"该成员职责\"}}]}}\n限制：最多 {} 条规则；每条 1..={} 个条件；keywords 有 1..={} 个非空关键词，每词最多 {} Unicode 字符。其他条件可为 {{\"type\":\"has_images\"}} / {{\"type\":\"tool_error\"}} / {{\"type\":\"structured_output\"}} / {{\"type\":\"input_length\",\"min\":0,\"max\":1000}} / {{\"type\":\"difficulty\",\"difficulty\":\"simple\"}} / {{\"type\":\"difficulty\",\"difficulty\":\"complex\"}}，长度至少一个非负整数边界，另一个可为 null。对于按任务难度分工的规则，优先使用 difficulty 条件（simple 对应 Flash，complex 对应旗舰），避免只靠脆弱关键词。规则 id 为 1..=64 小写英文字母、数字或连字符且不可重复，name 非空；match_mode 为 any 或 all；on_no_match 为 default 或 reject；每个所选成员必须且只能有一条非空职责（最多 2000 字符）。{generation_mode}不得输出用户描述原文作为职责、规则名称或额外说明。",
        input, MAX_ROUTE_RULES, MAX_ROUTE_CONDITIONS, MAX_ROUTE_KEYWORDS, MAX_ROUTE_KEYWORD_CHARS
    )
}

#[cfg(test)]
mod tests;
