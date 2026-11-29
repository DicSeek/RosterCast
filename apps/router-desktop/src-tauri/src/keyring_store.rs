use std::collections::HashMap;
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

use router_core::config::{Config, SecretSource, SecretString};
use router_core::secrets::{mask_secret, EnvSecretProvider, SecretProvider};

const KEYRING_SERVICE: &str = "com.modelrouter.desktop";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretStatusItem {
    pub key_name: String,
    pub configured: bool,
    pub source_used: Option<String>,
    pub masked_preview: Option<String>,
}

/// Desktop secret provider combining optional mock-demo overrides,
/// Windows Credential Manager (`keyring`), and process environment variables.
pub struct DesktopSecretProvider {
    mock_overrides: RwLock<Option<HashMap<String, SecretString>>>,
}

impl Default for DesktopSecretProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopSecretProvider {
    pub fn new() -> Self {
        Self {
            mock_overrides: RwLock::new(None),
        }
    }

    pub fn set_mock_overrides(&self, overrides: Option<HashMap<String, SecretString>>) {
        *self.mock_overrides.write().expect("mock overrides lock") = overrides;
    }

    pub fn get_real_secret_with_source(
        &self,
        key_name: &str,
        source: SecretSource,
    ) -> Option<SecretString> {
        match source {
            SecretSource::Keyring => self.get_keyring_secret(key_name),
            SecretSource::Env => EnvSecretProvider.get_secret(key_name),
            SecretSource::EnvOrKeyring => self
                .get_keyring_secret(key_name)
                .or_else(|| EnvSecretProvider.get_secret(key_name)),
        }
    }

    /// Returns a `SecretProvider` view that ignores mock-demo overrides and checks
    /// only real configured sources (Windows Credential Manager / environment).
    pub fn real_only(&self) -> RealOnlySecretProvider<'_> {
        RealOnlySecretProvider(self)
    }

    pub fn set_keyring_secret(&self, key_name: &str, value: &str) -> Result<String, String> {
        let trimmed_key = key_name.trim();
        if trimmed_key.is_empty() {
            return Err("密钥引用名不能为空".to_string());
        }
        let trimmed_value = value.trim();
        if trimmed_value.is_empty() {
            return Err("密钥值不能为空".to_string());
        }
        let entry = keyring::Entry::new(KEYRING_SERVICE, trimmed_key)
            .map_err(|e| format!("无法访问 Windows 凭据管理器: {e}"))?;
        entry
            .set_password(trimmed_value)
            .map_err(|e| format!("写入 Windows 凭据管理器失败: {e}"))?;
        Ok(mask_secret(trimmed_value))
    }

    pub fn delete_keyring_secret(&self, key_name: &str) -> Result<(), String> {
        let trimmed_key = key_name.trim();
        if trimmed_key.is_empty() {
            return Ok(());
        }
        let entry = keyring::Entry::new(KEYRING_SERVICE, trimmed_key)
            .map_err(|e| format!("无法访问 Windows 凭据管理器: {e}"))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("删除 Windows 凭据失败: {e}")),
        }
    }

    pub fn get_keyring_secret(&self, key_name: &str) -> Option<SecretString> {
        let trimmed_key = key_name.trim();
        if trimmed_key.is_empty() {
            return None;
        }
        let entry = keyring::Entry::new(KEYRING_SERVICE, trimmed_key).ok()?;
        match entry.get_password() {
            Ok(val) if !val.trim().is_empty() => Some(SecretString::new(val)),
            _ => None,
        }
    }

    /// Returns masked status ONLY. Never exposes plaintext secrets.
    pub fn inspect_status(&self, key_name: &str, source: SecretSource) -> SecretStatusItem {
        if let Some(mock_map) = self
            .mock_overrides
            .read()
            .expect("mock overrides lock")
            .as_ref()
        {
            if let Some(val) = mock_map.get(key_name) {
                return SecretStatusItem {
                    key_name: key_name.to_string(),
                    configured: true,
                    source_used: Some("mock_demo".to_string()),
                    masked_preview: Some(mask_secret(val.expose())),
                };
            }
        }

        let env_val = if source == SecretSource::Keyring {
            None
        } else {
            EnvSecretProvider.get_secret(key_name)
        };
        let keyring_val = if source == SecretSource::Env {
            None
        } else {
            self.get_keyring_secret(key_name)
        };

        let (val_opt, source_used) = match source {
            SecretSource::Keyring => (keyring_val, Some("keyring")),
            SecretSource::Env => (env_val, Some("env")),
            SecretSource::EnvOrKeyring => {
                if keyring_val.is_some() {
                    (keyring_val, Some("keyring"))
                } else if env_val.is_some() {
                    (env_val, Some("env"))
                } else {
                    (None, None)
                }
            }
        };

        match val_opt {
            Some(s) => SecretStatusItem {
                key_name: key_name.to_string(),
                configured: true,
                source_used: source_used.map(str::to_string),
                masked_preview: Some(mask_secret(s.expose())),
            },
            None => SecretStatusItem {
                key_name: key_name.to_string(),
                configured: false,
                source_used: None,
                masked_preview: None,
            },
        }
    }

    pub fn list_statuses_for_config(&self, config: &Config) -> Vec<SecretStatusItem> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        if seen.insert(config.server.token_env.clone()) {
            out.push(self.inspect_status(&config.server.token_env, config.server.token_source));
        }
        for p in &config.providers {
            if seen.insert(p.api_key_env.clone()) {
                out.push(self.inspect_status(&p.api_key_env, p.secret_source));
            }
        }
        out
    }

    /// Collects all currently active secret values so diagnostic export can
    /// verify zero secret leakage.
    pub fn collect_active_sentinels(&self, config: &Config) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(s) =
            self.get_secret_with_source(&config.server.token_env, config.server.token_source)
        {
            out.push(s.expose().to_string());
        }
        for p in &config.providers {
            if let Some(s) = self.get_secret_with_source(&p.api_key_env, p.secret_source) {
                out.push(s.expose().to_string());
            }
        }
        out
    }
}

impl SecretProvider for DesktopSecretProvider {
    fn get_secret(&self, key_name: &str) -> Option<SecretString> {
        self.get_secret_with_source(key_name, SecretSource::EnvOrKeyring)
    }

    fn get_secret_with_source(&self, key_name: &str, source: SecretSource) -> Option<SecretString> {
        if let Some(mock_map) = self
            .mock_overrides
            .read()
            .expect("mock overrides lock")
            .as_ref()
        {
            if let Some(val) = mock_map.get(key_name) {
                return Some(val.clone());
            }
        }

        self.get_real_secret_with_source(key_name, source)
    }
}

/// View over `DesktopSecretProvider` that bypasses mock-demo overrides so real
/// secret availability can be verified before exiting mock mode.
pub struct RealOnlySecretProvider<'a>(&'a DesktopSecretProvider);

impl SecretProvider for RealOnlySecretProvider<'_> {
    fn get_secret(&self, key_name: &str) -> Option<SecretString> {
        self.0
            .get_real_secret_with_source(key_name, SecretSource::EnvOrKeyring)
    }

    fn get_secret_with_source(&self, key_name: &str, source: SecretSource) -> Option<SecretString> {
        self.0.get_real_secret_with_source(key_name, source)
    }
}
