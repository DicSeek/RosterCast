//! Opt-in runtime classification. The synchronous selectors and offline preview
//! never perform IO. Nothing here logs prompts, upstream bodies, or parse errors.
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderValue};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::config::{
    Config, Protocol, ResolvedSecrets, RouteClassifierConfig, RouteGroup, RouteMember,
};
use crate::routing::RouteRequest;
use crate::upstream::client::UpstreamClient;

pub mod hybrid;

const MAX_RESPONSE_BYTES: usize = 32 * 1024;

fn classifier_body(
    model: &str,
    protocol: Protocol,
    tokens: u64,
    instruction: &str,
    prompt: &str,
) -> Value {
    match protocol {
        Protocol::Responses => json!({
            "model": model, "instructions": instruction, "input": prompt,
            "max_output_tokens": tokens, "store": false, "stream": false,
            "text": {"format": {"type": "json_object"}},
        }),
        // No history, tools, or state tokens on either wire.
        Protocol::Messages => json!({
            "model": model, "system": instruction,
            "messages": [{"role": "user", "content": prompt}],
            "max_tokens": tokens, "stream": false,
        }),
    }
}

async fn send_classifier(
    secrets: &ResolvedSecrets,
    client: &UpstreamClient,
    provider: &crate::config::ProviderConfig,
    classifier: &RouteClassifierConfig,
    body: &Value,
) -> Result<String, &'static str> {
    let endpoint = match provider.protocol {
        Protocol::Responses => "/responses",
        Protocol::Messages => "/messages",
    };
    let mut headers = HeaderMap::new();
    if provider.protocol == Protocol::Messages && provider.default_anthropic_version.is_none() {
        headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    }
    let timeout = Duration::from_millis(classifier.timeout_ms);
    let bytes = tokio::time::timeout(timeout, async {
        let response = client
            .post_json(
                provider,
                secrets,
                endpoint,
                None,
                &headers,
                serde_json::to_vec(&body).map_err(|_| "classifier request serialization failed")?,
            )
            .await
            .map_err(|_| "classifier transport failed (not retried)")?;
        if !response.status().is_success() {
            // Do not read/echo error bodies, even for 429/5xx.
            return Err("classifier returned an unsuccessful status (not retried)");
        }
        UpstreamClient::read_body_limited(response, MAX_RESPONSE_BYTES, timeout)
            .await
            .map_err(|_| "classifier body read failed or exceeded limit")
    })
    .await
    .map_err(|_| "classifier timed out (not retried)")??;
    let envelope: Value =
        serde_json::from_slice(&bytes).map_err(|_| "classifier response is not JSON")?;
    extract_text(&envelope, provider.protocol)
}

fn extract_text(envelope: &Value, protocol: Protocol) -> Result<String, &'static str> {
    let mut text = String::new();
    match protocol {
        Protocol::Responses => {
            if envelope["status"] != "completed" {
                return Err("classifier response is incomplete");
            }
            let output = envelope["output"]
                .as_array()
                .ok_or("classifier output is missing")?;
            for item in output {
                if item["type"] == "reasoning" {
                    continue;
                }
                if item["type"] != "message" || item["role"] != "assistant" {
                    return Err("classifier output is not text");
                }
                for part in item["content"]
                    .as_array()
                    .ok_or("classifier text is missing")?
                {
                    if part["type"] != "output_text" {
                        return Err("classifier refused or returned non-text");
                    }
                    text.push_str(part["text"].as_str().ok_or("classifier text is invalid")?);
                }
            }
        }
        Protocol::Messages => {
            if envelope["stop_reason"] != "end_turn" {
                return Err("classifier response is incomplete or refused");
            }
            for part in envelope["content"]
                .as_array()
                .ok_or("classifier text is missing")?
            {
                if part["type"] != "text" {
                    return Err("classifier returned non-text");
                }
                text.push_str(part["text"].as_str().ok_or("classifier text is invalid")?);
            }
        }
    }
    Ok(text)
}
