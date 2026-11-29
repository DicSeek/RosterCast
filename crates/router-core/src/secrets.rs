use std::collections::HashMap;
use std::sync::Arc;

use crate::config::{SecretSource, SecretString};

/// Abstraction over where local gateway tokens and upstream API keys come from.
/// CLI uses `EnvSecretProvider`; the desktop app chains Windows Credential Manager
/// with `EnvSecretProvider`.
pub trait SecretProvider: Send + Sync {
    fn get_secret(&self, key_name: &str) -> Option<SecretString>;

    fn get_secret_with_source(
        &self,
        key_name: &str,
        _source: SecretSource,
    ) -> Option<SecretString> {
        self.get_secret(key_name)
    }
}

/// Reads secrets strictly from process environment variables.
#[derive(Debug, Default, Clone, Copy)]
pub struct EnvSecretProvider;

impl SecretProvider for EnvSecretProvider {
    fn get_secret(&self, key_name: &str) -> Option<SecretString> {
        match std::env::var(key_name) {
            Ok(val) if !val.trim().is_empty() => Some(SecretString::new(val)),
            _ => None,
        }
    }

    fn get_secret_with_source(&self, key_name: &str, source: SecretSource) -> Option<SecretString> {
        match source {
            SecretSource::Keyring => None,
            SecretSource::Env | SecretSource::EnvOrKeyring => self.get_secret(key_name),
        }
    }
}

/// In-memory map-backed secret provider for tests and offline mock demo mode.
#[derive(Debug, Default, Clone)]
pub struct MapSecretProvider {
    values: HashMap<String, SecretString>,
}

impl MapSecretProvider {
    pub fn new(values: HashMap<String, SecretString>) -> Self {
        Self { values }
    }

    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.values
            .insert(key.into(), SecretString::new(value.into()));
    }
}

impl SecretProvider for MapSecretProvider {
    fn get_secret(&self, key_name: &str) -> Option<SecretString> {
        self.values
            .get(key_name)
            .filter(|v| !v.expose().trim().is_empty())
            .cloned()
    }
}

/// Chains multiple `SecretProvider` implementations in priority order.
#[derive(Default, Clone)]
pub struct ChainSecretProvider {
    providers: Vec<Arc<dyn SecretProvider>>,
}

impl ChainSecretProvider {
    pub fn new(providers: Vec<Arc<dyn SecretProvider>>) -> Self {
        Self { providers }
    }
}

impl SecretProvider for ChainSecretProvider {
    fn get_secret(&self, key_name: &str) -> Option<SecretString> {
        for p in &self.providers {
            if let Some(s) = p.get_secret(key_name) {
                return Some(s);
            }
        }
        None
    }

    fn get_secret_with_source(&self, key_name: &str, source: SecretSource) -> Option<SecretString> {
        for p in &self.providers {
            if let Some(s) = p.get_secret_with_source(key_name, source) {
                return Some(s);
            }
        }
        None
    }
}

/// Returns a non-reversible masked preview of a secret (e.g. `sk-••••1234`)
/// suitable for UI display without exposing the underlying key.
pub fn mask_secret(raw: &str) -> String {
    let trimmed = raw.trim();
    let total = trimmed.chars().count();
    if total == 0 {
        return String::new();
    }
    if total <= 6 {
        return "••••••".to_string();
    }
    let prefix: String = trimmed.chars().take(3).collect();
    let suffix_rev: Vec<char> = trimmed.chars().rev().take(4).collect();
    let suffix: String = suffix_rev.into_iter().rev().collect();
    format!("{prefix}••••{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_secret_handles_short_and_long_values() {
        assert_eq!(mask_secret(""), "");
        assert_eq!(mask_secret("abc"), "••••••");
        assert_eq!(mask_secret("sk-test-abcdef1234"), "sk-••••1234");
    }

    #[test]
    fn chain_provider_respects_priority() {
        let mut m1 = MapSecretProvider::default();
        m1.insert("K1", "from-first");
        let mut m2 = MapSecretProvider::default();
        m2.insert("K1", "from-second");
        m2.insert("K2", "only-second");

        let chain = ChainSecretProvider::new(vec![Arc::new(m1), Arc::new(m2)]);
        assert_eq!(chain.get_secret("K1").unwrap().expose(), "from-first");
        assert_eq!(chain.get_secret("K2").unwrap().expose(), "only-second");
        assert!(chain.get_secret("K3").is_none());
    }
}
