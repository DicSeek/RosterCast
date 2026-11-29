//! Explicit control-plane probe: draft provider + optional unsaved key, no
//! gateway routing, telemetry, persistence or automatic retries.
use std::collections::HashMap;
use std::time::{Duration, Instant};

use router_core::config::{
    validate_base_url, Config, Protocol, ProviderConfig, ResolvedSecrets, SecretString,
};
use router_core::secrets::SecretProvider;
use router_core::upstream::client::{UpstreamCallError, UpstreamClient};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::State;

use super::{ai::extract_output_text, DesktopState};

const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const INSTRUCTION: &str = "You are a connectivity test. Reply with exactly: OK";
const INPUT: &str = "Reply with exactly OK.";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelAvailabilityResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub reply_preview: Option<String>,
    pub message: String,
}

#[tauri::command]
pub async fn test_model_availability(
    state: State<'_, DesktopState>,
    provider: ProviderConfig,
    model_id: String,
    inline_api_key: Option<String>,
) -> Result<ModelAvailabilityResult, String> {
    Ok(test_model_availability_with_config(
        &state.controller.config_snapshot(),
        state.secrets.as_ref(),
        &provider,
        &model_id,
        inline_api_key.as_deref(),
    )
    .await)
}

pub(crate) async fn test_model_availability_with_config(
    config: &Config,
    secrets: &dyn SecretProvider,
    provider: &ProviderConfig,
    model_id: &str,
    inline_api_key: Option<&str>,
) -> ModelAvailabilityResult {
    let started = Instant::now();
    let outcome = async {
        let model_id = model_id.trim();
        if model_id.is_empty() {
            return Err("请先填写模型 ID".to_string());
        }
        // Validation errors can contain a URL with embedded credentials. Do not
        // forward them, nor any transport/error body supplied by the upstream.
        validate_base_url(provider).map_err(|_| {
            "供应商地址无效：请填写 HTTPS 协议根路径（如 /v1）；HTTP 仅允许显式启用的本机回环地址，且地址不能包含凭据、查询参数或完整端点".to_string()
        })?;
        let key = inline_api_key
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(SecretString::new)
            .or_else(|| secrets.get_secret_with_source(&provider.api_key_env, provider.secret_source))
            .filter(|key| !key.expose().trim().is_empty())
            .ok_or("未找到供应商 API 密钥，请填写密钥或检查所选凭据来源")?;
        let resolved = ResolvedSecrets {
            local_token: SecretString::new("unused-for-control-plane"),
            provider_keys: HashMap::from([(provider.name.clone(), key.clone())]),
        };
        let (endpoint, body) = match provider.protocol {
            Protocol::Responses => ("/responses", json!({
                "model": model_id, "instructions": INSTRUCTION, "input": INPUT,
                "max_output_tokens": 64, "store": false, "stream": false
            })),
            Protocol::Messages => ("/messages", json!({
                "model": model_id, "system": INSTRUCTION,
                "messages": [{"role": "user", "content": INPUT}],
                "max_tokens": 64, "stream": false
            })),
        };
        let timeout = Duration::from_millis(config.server.request_timeout_ms.max(1))
            .min(PROBE_TIMEOUT);
        let mut client = UpstreamClient::new(config).map_err(|_| "初始化模型测试客户端失败")?;
        client.first_byte_timeout = timeout;
        let mut headers = reqwest::header::HeaderMap::new();
        if provider.protocol == Protocol::Messages && provider.default_anthropic_version.is_none() {
            headers.insert("anthropic-version", reqwest::header::HeaderValue::from_static("2023-06-01"));
        }
        let bytes = tokio::time::timeout(timeout, async {
            let response = client.post_json(
                provider, &resolved, endpoint, None, &headers,
                serde_json::to_vec(&body).map_err(|_| "构造模型测试请求失败".to_string())?,
            ).await.map_err(|error| match error {
                UpstreamCallError::Timeout(_) => "模型测试超时（未自动重试）".to_string(),
                UpstreamCallError::ConnectUnaccepted(_) => "无法连接供应商".to_string(),
                UpstreamCallError::RedirectBlocked => "供应商重定向已被拦截".to_string(),
                UpstreamCallError::Transport(_) => "供应商请求失败，请检查认证与网络配置".to_string(),
            })?;
            if !response.status().is_success() {
                return Err(format!("供应商返回 HTTP {}（错误正文不展示）", response.status().as_u16()));
            }
            UpstreamClient::read_body_limited(response, MAX_RESPONSE_BYTES, timeout).await.map_err(|error| {
                if error.contains("size limit") {
                    "模型测试响应超过 64 KiB 限制".to_string()
                } else if error.contains("timed out") {
                    "模型测试超时（未自动重试）".to_string()
                } else {
                    "模型测试响应读取失败".to_string()
                }
            })
        }).await.map_err(|_| "模型测试超时（未自动重试）".to_string())??;
        let envelope: Value = serde_json::from_slice(&bytes).map_err(|_| "供应商响应不是有效 JSON")?;
        if envelope.get("error").is_some_and(|error| !error.is_null()) {
            return Err("供应商响应包含错误（错误正文不展示）".to_string());
        }
        let text = extract_output_text(&envelope, provider.protocol)
            .map_err(|_| "响应未完成、被截断或没有文本，未通过测试")?;
        let ok = text.trim().trim_matches(['.', '!', '。', '！']).trim().eq_ignore_ascii_case("OK");
        // Redact BEFORE truncation so even a key spanning the preview boundary
        // cannot leak. Never return raw envelopes or upstream error messages.
        let redacted = text.replace(key.expose(), "[REDACTED]");
        let compact = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut preview: String = compact.chars().filter(|c| !c.is_control()).take(160).collect();
        if compact.chars().count() > 160 { preview.push('…'); }
        Ok((ok, preview))
    }.await;
    let latency_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    match outcome {
        Ok((ok, preview)) => ModelAvailabilityResult {
            ok,
            latency_ms,
            reply_preview: Some(preview),
            message: if ok {
                "模型已完整回复 OK"
            } else {
                "模型未按要求回复 OK"
            }
            .into(),
        },
        Err(message) => ModelAvailabilityResult {
            ok: false,
            latency_ms,
            reply_preview: None,
            message,
        },
    }
}

#[cfg(test)]
mod tests;
