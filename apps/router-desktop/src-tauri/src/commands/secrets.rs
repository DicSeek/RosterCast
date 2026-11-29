use std::fmt::Write as _;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use router_core::config::{validate_base_url, Config, ProviderConfig, SecretSource, SecretString};
use router_core::secrets::SecretProvider;
use router_core::upstream::client::{
    fetch_provider_models as core_fetch_provider_models, DiscoveredModel,
};

use crate::keyring_store::{DesktopSecretProvider, SecretStatusItem};

use super::{emit_status, DesktopState};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneratedLocalToken {
    #[serde(flatten)]
    pub status: SecretStatusItem,
}

fn config_uses_non_env_secret(cfg: &Config, key_name: &str) -> bool {
    let trimmed = key_name.trim();
    if trimmed.is_empty() {
        return false;
    }
    if cfg.server.token_env.trim() == trimmed && cfg.server.token_source != SecretSource::Env {
        return true;
    }
    cfg.providers
        .iter()
        .any(|p| p.api_key_env.trim() == trimmed && p.secret_source != SecretSource::Env)
}

async fn reload_running_gateway_if_key_active(
    app: Option<&AppHandle>,
    state: &DesktopState,
    key_name: &str,
) -> Result<bool, String> {
    if state.mock_server.status().await.active {
        return Ok(false);
    }
    let status = state.controller.status().await;
    if !status.running {
        return Ok(false);
    }
    let cfg = state.controller.config_snapshot();
    if !config_uses_non_env_secret(&cfg, key_name) {
        return Ok(false);
    }
    let real_secrets = state.secrets.real_only();
    let updated = state.controller.reload_config(cfg, &real_secrets).await?;
    if let Some(app_handle) = app {
        emit_status(app_handle, &updated);
    }
    Ok(true)
}

#[tauri::command]
pub async fn set_secret(
    app: AppHandle,
    state: State<'_, DesktopState>,
    key_name: String,
    value: String,
) -> Result<SecretStatusItem, String> {
    let trimmed_key = key_name.trim().to_string();
    ensure_keyring_write_allowed(&state, &trimmed_key)?;
    let masked = state.secrets.set_keyring_secret(&trimmed_key, &value)?;
    reload_running_gateway_if_key_active(Some(&app), &state, &trimmed_key).await?;
    Ok(SecretStatusItem {
        key_name: trimmed_key,
        configured: true,
        source_used: Some("keyring".to_string()),
        masked_preview: Some(masked),
    })
}

#[tauri::command]
pub async fn delete_secret(state: State<'_, DesktopState>, key_name: String) -> Result<(), String> {
    ensure_keyring_write_allowed(&state, key_name.trim())?;
    state.secrets.delete_keyring_secret(&key_name)
}

#[tauri::command]
pub async fn fetch_provider_models(
    state: State<'_, DesktopState>,
    provider: ProviderConfig,
    inline_api_key: Option<String>,
) -> Result<Vec<DiscoveredModel>, String> {
    validate_base_url(&provider).map_err(|e| e.to_string())?;

    let api_key = match inline_api_key
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        Some(raw) => SecretString::new(raw),
        None => state
            .secrets
            .get_secret_with_source(&provider.api_key_env, provider.secret_source)
            .ok_or_else(|| {
                format!(
                    "未找到供应商 '{}' 的 API 密钥（引用名 '{}'），请先在输入框填写或存入凭据库",
                    provider.name, provider.api_key_env
                )
            })?,
    };

    core_fetch_provider_models(&provider, &api_key, Duration::from_secs(15)).await
}

#[tauri::command]
pub async fn list_secret_statuses(
    state: State<'_, DesktopState>,
) -> Result<Vec<SecretStatusItem>, String> {
    let cfg = state.controller.config_snapshot();
    Ok(state.secrets.list_statuses_for_config(&cfg))
}

pub(crate) fn ensure_local_token_if_needed(secrets: &DesktopSecretProvider, config: &Config) {
    use router_core::config::SecretSource;
    if config.server.token_source == SecretSource::Env {
        return;
    }
    let key_name = config.server.token_env.trim();
    if key_name.is_empty() {
        return;
    }
    if secrets
        .real_only()
        .get_secret_with_source(key_name, config.server.token_source)
        .is_none()
    {
        if let Ok(token) = generate_secure_local_token() {
            if let Err(err) = secrets.set_keyring_secret(key_name, &token) {
                tracing::warn!(key = %key_name, error = %err, "自动生成本机网关令牌后写入凭据库失败");
            }
        }
    }
}

fn generate_secure_local_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("生成密码学安全随机令牌失败: {e}"))?;
    let mut token = String::with_capacity("mr_tok_".len() + bytes.len() * 2);
    token.push_str("mr_tok_");
    for b in bytes {
        let _ = write!(&mut token, "{b:02x}");
    }
    Ok(token)
}

fn config_key_is_env_only(config: &Config, key_name: &str) -> bool {
    (config.server.token_env == key_name && config.server.token_source == SecretSource::Env)
        || config.providers.iter().any(|provider| {
            provider.api_key_env == key_name && provider.secret_source == SecretSource::Env
        })
}

fn ensure_keyring_write_allowed(state: &DesktopState, key_name: &str) -> Result<(), String> {
    let cfg = state.controller.config_snapshot();
    if config_key_is_env_only(&cfg, key_name) {
        return Err(format!(
            "密钥引用 '{key_name}' 配置为仅环境变量，凭据库写入不会生效"
        ));
    }
    Ok(())
}

#[tauri::command]
pub async fn generate_local_token(
    app: AppHandle,
    state: State<'_, DesktopState>,
    key_name: Option<String>,
) -> Result<GeneratedLocalToken, String> {
    let target_key = key_name
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
        .unwrap_or_else(|| state.controller.config_snapshot().server.token_env);
    ensure_keyring_write_allowed(&state, &target_key)?;
    let token = generate_secure_local_token()?;
    let masked = state.secrets.set_keyring_secret(&target_key, &token)?;
    reload_running_gateway_if_key_active(Some(&app), &state, &target_key).await?;
    Ok(GeneratedLocalToken {
        status: SecretStatusItem {
            key_name: target_key,
            configured: true,
            source_used: Some("keyring".to_string()),
            masked_preview: Some(masked),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::default_starter_config;

    #[test]
    fn config_uses_non_env_secret_matches_local_and_provider_keys() {
        let mut cfg = default_starter_config();
        assert!(config_uses_non_env_secret(&cfg, "ROUTER_LOCAL_TOKEN"));
        assert!(config_uses_non_env_secret(&cfg, "OPENAI_API_KEY"));
        assert!(!config_uses_non_env_secret(&cfg, "UNRELATED_KEY"));

        cfg.server.token_source = SecretSource::Env;
        assert!(!config_uses_non_env_secret(&cfg, "ROUTER_LOCAL_TOKEN"));
    }

    #[test]
    fn env_only_keys_reject_meaningless_keyring_writes() {
        let mut cfg = default_starter_config();
        cfg.server.token_source = SecretSource::Env;
        assert!(config_key_is_env_only(&cfg, "ROUTER_LOCAL_TOKEN"));
        assert!(!config_key_is_env_only(&cfg, "OPENAI_API_KEY"));
        cfg.server.token_source = SecretSource::EnvOrKeyring;
        assert!(!config_key_is_env_only(&cfg, "ROUTER_LOCAL_TOKEN"));
    }

    #[test]
    fn generate_secure_local_token_is_random_and_formatted() {
        let t1 = generate_secure_local_token().expect("token 1");
        let t2 = generate_secure_local_token().expect("token 2");
        assert!(t1.starts_with("mr_tok_"));
        assert!(t2.starts_with("mr_tok_"));
        assert_eq!(t1.len(), "mr_tok_".len() + 64);
        assert_ne!(t1, t2);
        assert!(t1["mr_tok_".len()..].chars().all(|c| c.is_ascii_hexdigit()));
    }
}
