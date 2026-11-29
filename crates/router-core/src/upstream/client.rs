use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE};
use reqwest::{redirect, Client, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{
    validate_base_url, AuthMode, Config, Protocol, ProviderConfig, ResolvedSecrets, SecretString,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveredModel {
    pub id: String,
    pub display_name: Option<String>,
    pub owned_by: Option<String>,
    #[serde(default)]
    pub context_window: Option<u64>,
    #[serde(default)]
    pub max_output_tokens: Option<u64>,
}

#[derive(Clone)]
pub struct UpstreamClient {
    http: Client,
    pub first_byte_timeout: Duration,
    pub stream_idle_timeout: Duration,
    pub request_timeout: Duration,
    /// 读取入站请求体的时限（见 `ServerConfig::body_timeout_ms`）。
    pub body_timeout: Duration,
}

#[derive(Debug)]
pub enum UpstreamCallError {
    /// Failed before upstream accepted the request (TCP/DNS/TLS connect failure).
    ConnectUnaccepted(String),
    /// Timed out waiting for first byte / response.
    Timeout(String),
    /// Upstream returned a 3xx redirect (blocked by policy).
    RedirectBlocked,
    /// Other transport failure after request may have been accepted.
    Transport(String),
}

impl UpstreamClient {
    pub fn new(config: &Config) -> Result<Self, String> {
        let http =
            build_shared_http_client(Duration::from_millis(config.server.connect_timeout_ms))?;

        Ok(Self {
            http,
            first_byte_timeout: Duration::from_millis(config.server.first_byte_timeout_ms),
            stream_idle_timeout: Duration::from_millis(config.server.stream_idle_timeout_ms),
            request_timeout: Duration::from_millis(config.server.request_timeout_ms),
            body_timeout: Duration::from_millis(config.server.body_timeout_ms),
        })
    }

    pub async fn post_json(
        &self,
        provider: &ProviderConfig,
        secrets: &ResolvedSecrets,
        endpoint_suffix: &str,
        query: Option<&str>,
        extra_headers: &HeaderMap,
        body_bytes: Vec<u8>,
    ) -> Result<Response, UpstreamCallError> {
        let mut url = format!("{}{}", provider.normalized_base_url(), endpoint_suffix);
        if let Some(q) = query {
            if !q.is_empty() {
                url.push('?');
                url.push_str(q);
            }
        }

        let api_key = secrets
            .provider_keys
            .get(&provider.name)
            .ok_or_else(|| UpstreamCallError::Transport("missing provider credential".into()))?;

        let mut headers = build_provider_headers(provider, api_key, extra_headers, false)?;
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

        let req_fut = self
            .http
            .post(&url)
            .headers(headers)
            .body(body_bytes)
            .send();

        let resp = match tokio::time::timeout(self.first_byte_timeout, req_fut).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                if e.is_connect() {
                    return Err(UpstreamCallError::ConnectUnaccepted(
                        "upstream connection refused or unreachable".to_string(),
                    ));
                }
                if e.is_timeout() {
                    return Err(UpstreamCallError::Timeout(
                        "upstream connection or header timeout".to_string(),
                    ));
                }
                return Err(UpstreamCallError::Transport(
                    "upstream transport failure".to_string(),
                ));
            }
            Err(_) => {
                return Err(UpstreamCallError::Timeout(
                    "upstream first-byte timeout exceeded".to_string(),
                ));
            }
        };

        if resp.status().is_redirection() {
            return Err(UpstreamCallError::RedirectBlocked);
        }

        Ok(resp)
    }

    /// Reads a non-streaming response with both a byte cap and a deadline.
    /// Callers use this for untrusted JSON responses that must not be allowed to
    /// grow without bound after the response headers have arrived.
    pub async fn read_body_limited(
        response: Response,
        max_bytes: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, String> {
        if response
            .content_length()
            .is_some_and(|length| length > max_bytes as u64)
        {
            return Err("upstream response body exceeded the configured size limit".into());
        }

        let read_body = async move {
            let mut stream = response.bytes_stream();
            let mut body = Vec::new();
            while let Some(chunk) = stream.next().await {
                let chunk =
                    chunk.map_err(|_| "failed to read upstream response body".to_string())?;
                if body.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(
                        "upstream response body exceeded the configured size limit".to_string()
                    );
                }
                body.extend_from_slice(&chunk);
            }
            Ok(body)
        };

        tokio::time::timeout(timeout, read_body)
            .await
            .map_err(|_| "upstream response body read timed out".to_string())?
    }
}

fn build_shared_http_client(connect_timeout: Duration) -> Result<Client, String> {
    Client::builder()
        .redirect(redirect::Policy::none())
        .connect_timeout(connect_timeout)
        // 连接池：流式请求占满并发后仍能复用 TLS 连接，省掉每次请求的握手 RTT。
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(16)
        .tcp_keepalive(Duration::from_secs(30))
        .http2_adaptive_window(true)
        .build()
        .map_err(|e| format!("failed to build upstream HTTP client: {e}"))
}

fn build_provider_headers(
    provider: &ProviderConfig,
    api_key: &SecretString,
    extra_headers: &HeaderMap,
    include_default_anthropic_version: bool,
) -> Result<HeaderMap, UpstreamCallError> {
    let mut headers = HeaderMap::new();

    // Optional per-provider User-Agent (some relay services allowlist clients).
    if let Some(ua) = provider.user_agent.as_deref().map(str::trim) {
        if !ua.is_empty() {
            let val = HeaderValue::from_str(ua)
                .map_err(|_| UpstreamCallError::Transport("invalid user_agent header".into()))?;
            headers.insert(reqwest::header::USER_AGENT, val);
        }
    }

    match provider.effective_auth_mode() {
        AuthMode::Bearer => {
            let val = HeaderValue::from_str(&format!("Bearer {}", api_key.expose()))
                .map_err(|_| UpstreamCallError::Transport("invalid bearer token header".into()))?;
            headers.insert(reqwest::header::AUTHORIZATION, val);
        }
        AuthMode::XApiKey => {
            let val = HeaderValue::from_str(api_key.expose())
                .map_err(|_| UpstreamCallError::Transport("invalid x-api-key header".into()))?;
            headers.insert(HeaderName::from_static("x-api-key"), val);
        }
    }

    // Copy only safe protocol-specific allowlisted headers.
    if provider.protocol == Protocol::Messages {
        if let Some(ver) = extra_headers.get("anthropic-version") {
            headers.insert(HeaderName::from_static("anthropic-version"), ver.clone());
        } else if let Some(default_ver) = &provider.default_anthropic_version {
            if let Ok(val) = HeaderValue::from_str(default_ver) {
                headers.insert(HeaderName::from_static("anthropic-version"), val);
            }
        } else if include_default_anthropic_version {
            headers.insert(
                HeaderName::from_static("anthropic-version"),
                HeaderValue::from_static("2023-06-01"),
            );
        }
        if let Some(beta) = extra_headers.get("anthropic-beta") {
            headers.insert(HeaderName::from_static("anthropic-beta"), beta.clone());
        }
    }

    Ok(headers)
}

/// Fetches the upstream `/models` catalog for a provider using its configured
/// `base_url`, protocol auth headers, and loopback security rules.
///
/// 复用进程级共享连接池：配置页会反复调用该命令，每次新建 Client 都会
/// 重新握手并丢掉 TLS session 缓存（P1-7）。超时改为按请求计时。
pub async fn fetch_provider_models(
    provider: &ProviderConfig,
    api_key: &SecretString,
    timeout: Duration,
) -> Result<Vec<DiscoveredModel>, String> {
    validate_base_url(provider).map_err(|e| e.to_string())?;

    static MODELS_CLIENT: OnceLock<Client> = OnceLock::new();
    let http = MODELS_CLIENT.get_or_init(|| {
        // 降级路径也必须保留「重定向全拦截」，不能退回 reqwest 的默认策略。
        build_shared_http_client(Duration::from_secs(5)).unwrap_or_else(|err| {
            tracing::warn!("{err}; using a minimal redirect-blocking client");
            Client::builder()
                .redirect(redirect::Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .build()
                .expect("minimal HTTP client construction cannot fail")
        })
    });

    let url = format!("{}/models", provider.normalized_base_url());
    let headers = build_provider_headers(provider, api_key, &HeaderMap::new(), true)
        .map_err(|e| format!("构造请求头失败: {e:?}"))?;

    let resp = match tokio::time::timeout(timeout, http.get(&url).headers(headers).send()).await {
        Ok(Ok(resp)) => resp,
        Ok(Err(e)) if e.is_connect() => {
            return Err(format!(
                "无法连接到上游地址 {url}（请检查服务是否已启动或端口/地址是否正确）"
            ));
        }
        Ok(Err(e)) if e.is_timeout() => {
            return Err(format!("请求上游模型列表超时：{url}"));
        }
        Ok(Err(e)) => return Err(format!("请求上游模型列表失败：{e}")),
        Err(_) => return Err(format!("请求上游模型列表超时：{url}")),
    };

    if resp.status().is_redirection() {
        return Err("上游返回了重定向响应（出于安全策略已拦截）".to_string());
    }

    let status = resp.status();
    // 响应体读取同样限时：上游发完响应头后挂起也不能无限拖住调用方。
    let body = match tokio::time::timeout(timeout, resp.bytes()).await {
        Ok(Ok(body)) => body,
        Ok(Err(e)) => return Err(format!("读取上游响应体失败: {e}")),
        Err(_) => return Err(format!("读取上游模型列表响应超时：{url}")),
    };

    if !status.is_success() {
        let preview = String::from_utf8_lossy(&body);
        let snippet: String = preview.chars().take(240).collect();
        return Err(format!("上游返回 HTTP {status}: {snippet}"));
    }

    parse_discovered_models(&body)
}

pub fn parse_discovered_models(body: &[u8]) -> Result<Vec<DiscoveredModel>, String> {
    let value: Value =
        serde_json::from_slice(body).map_err(|e| format!("上游返回的不是有效 JSON：{e}"))?;

    let items = if let Some(arr) = value.get("data").and_then(Value::as_array) {
        arr
    } else if let Some(arr) = value.get("models").and_then(Value::as_array) {
        arr
    } else if let Some(arr) = value.as_array() {
        arr
    } else {
        return Err("响应 JSON 中未找到模型列表字段（data 或 models）".to_string());
    };

    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(items.len());

    for item in items {
        let parsed = match item {
            Value::String(s) => {
                let id = s.trim();
                if id.is_empty() {
                    continue;
                }
                DiscoveredModel {
                    id: id.to_string(),
                    display_name: None,
                    owned_by: None,
                    context_window: None,
                    max_output_tokens: None,
                }
            }
            Value::Object(map) => {
                let raw_id = map
                    .get("id")
                    .or_else(|| map.get("name"))
                    .or_else(|| map.get("model"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if raw_id.is_empty() {
                    continue;
                }
                let display_name = map
                    .get("display_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let owned_by = map
                    .get("owned_by")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let context_window = parse_positive_u64_fields(
                    map,
                    &[
                        "context_window",
                        "context_length",
                        "max_context_tokens",
                        "max_input_tokens",
                        "input_token_limit",
                    ],
                );
                let raw_max_output = parse_positive_u64_fields(
                    map,
                    &[
                        "max_output_tokens",
                        "max_completion_tokens",
                        "output_token_limit",
                        "max_tokens",
                    ],
                );
                let max_output_tokens = match (raw_max_output, context_window) {
                    (Some(out_limit), Some(ctx_limit)) => Some(out_limit.min(ctx_limit)),
                    (other, _) => other,
                };
                DiscoveredModel {
                    id: raw_id.to_string(),
                    display_name,
                    owned_by,
                    context_window,
                    max_output_tokens,
                }
            }
            _ => continue,
        };

        if seen.insert(parsed.id.clone()) {
            out.push(parsed);
        }
    }

    Ok(out)
}

fn parse_positive_u64_fields(map: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<u64> {
    for key in keys {
        let Some(val) = map.get(*key) else {
            continue;
        };
        let parsed = match val {
            Value::Number(num) => num.as_u64(),
            Value::String(text) => text.trim().parse::<u64>().ok(),
            _ => None,
        };
        if let Some(limit) = parsed {
            if limit > 0 {
                return Some(limit);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_agent_is_sent_only_when_configured() {
        let mut provider = ProviderConfig {
            name: "p".into(),
            base_url: "https://api.openai.com/v1".into(),
            protocol: Protocol::Responses,
            api_key_env: "KEY".into(),
            secret_source: Default::default(),
            auth_mode: None,
            allow_insecure_loopback: false,
            default_anthropic_version: None,
            user_agent: None,
        };
        let key = SecretString::new("sk-test");
        let headers = build_provider_headers(&provider, &key, &HeaderMap::new(), false).unwrap();
        assert!(headers.get(reqwest::header::USER_AGENT).is_none());

        provider.user_agent = Some("  ".into());
        let headers = build_provider_headers(&provider, &key, &HeaderMap::new(), false).unwrap();
        assert!(headers.get(reqwest::header::USER_AGENT).is_none());

        provider.user_agent = Some("claude-cli/2.1.0 (external, cli)".into());
        let headers = build_provider_headers(&provider, &key, &HeaderMap::new(), false).unwrap();
        assert_eq!(
            headers.get(reqwest::header::USER_AGENT).unwrap(),
            "claude-cli/2.1.0 (external, cli)"
        );
    }

    #[test]
    fn parses_openai_and_anthropic_models_payloads() {
        let openai = br#"{"object":"list","data":[{"id":"gpt-4.1-mini","owned_by":"openai"},{"id":"gpt-5","owned_by":"openai"},{"id":"gpt-4.1-mini"}]}"#;
        let res = parse_discovered_models(openai).unwrap();
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].id, "gpt-4.1-mini");
        assert_eq!(res[0].owned_by.as_deref(), Some("openai"));
        assert_eq!(res[1].id, "gpt-5");
        assert_eq!(res[0].context_window, None);
        assert_eq!(res[0].max_output_tokens, None);

        let anthropic =
            br#"{"data":[{"id":"claude-haiku-4-5","display_name":"Claude Haiku 4.5"}]}"#;
        let res2 = parse_discovered_models(anthropic).unwrap();
        assert_eq!(res2.len(), 1);
        assert_eq!(res2[0].display_name.as_deref(), Some("Claude Haiku 4.5"));
    }

    /// P1-7：模型列表用的共享客户端同样拒绝重定向（安全语义不能因复用而丢失）。
    #[tokio::test]
    async fn fetch_provider_models_shares_a_redirect_blocking_client() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let redirect_target = format!("http://{addr}/models");
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = vec![0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let body = format!(
                    "HTTP/1.1 302 Found\r\nlocation: {redirect_target}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                );
                let _ = sock.write_all(body.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });

        let provider = ProviderConfig {
            name: "p".into(),
            base_url: format!("http://{addr}/v1"),
            protocol: Protocol::Responses,
            api_key_env: "KEY".into(),
            secret_source: Default::default(),
            auth_mode: None,
            allow_insecure_loopback: true,
            default_anthropic_version: None,
            user_agent: None,
        };
        let key = SecretString::new("sk-test");
        let first = fetch_provider_models(&provider, &key, Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(first.contains("重定向"), "{first}");
        // 第二次调用走同一个共享 Client，行为必须完全一致（连接池复用不影响语义）。
        let second = fetch_provider_models(&provider, &key, Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(second.contains("重定向"), "{second}");
        server.abort();
    }

    #[test]
    fn parses_model_context_and_output_limits() {
        let payload = br#"{
            "object": "list",
            "data": [
                {
                    "id": "xingchiapi/gpt-6.1-sol",
                    "context_window": 922000,
                    "max_output_tokens": 128000
                },
                {
                    "id": "alt/model",
                    "context_length": "256000",
                    "max_completion_tokens": 300000
                }
            ]
        }"#;
        let res = parse_discovered_models(payload).unwrap();
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].context_window, Some(922_000));
        assert_eq!(res[0].max_output_tokens, Some(128_000));
        assert_eq!(res[1].context_window, Some(256_000));
        assert_eq!(res[1].max_output_tokens, Some(256_000));
    }
}
