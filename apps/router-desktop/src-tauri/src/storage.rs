use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use router_core::config::{
    BasicRoutingConfig, Capabilities, Config, ModelConfig, Protocol, ProviderConfig, RouteMember,
    RoutingConfig, SecretSource, ServerConfig,
};

/// 主题：与前端 `AppSettings["theme"]` 的字面值一一对应。以前这里是自由
/// `String`，磁盘上出现 `"Dark"` 之类值只会在界面上静默退化为浅色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default = "default_close_to_tray")]
    pub close_to_tray: bool,
    /// 未知字符串会在加载时回落到 `System` 并给出警告，而不是静默失效。
    #[serde(default)]
    pub theme: Theme,
    /// 应用启动时自动启动网关。客户端一旦接入了本网关，网关没跑就等于客户端不可用，
    /// 所以默认开启。
    #[serde(default = "default_autostart_gateway")]
    pub autostart_gateway: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            close_to_tray: default_close_to_tray(),
            theme: Theme::default(),
            autostart_gateway: default_autostart_gateway(),
        }
    }
}

fn default_close_to_tray() -> bool {
    true
}

fn default_autostart_gateway() -> bool {
    true
}

/// 显式目录重定向：调试及发行构建均可在临时目录离线验收，
/// 避免启动测试读写真实应用目录或客户端主目录。未设置时保留原路径。
fn directory_override(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn app_data_dir() -> PathBuf {
    if let Some(dir) = directory_override("MODEL_ROUTER_DATA_DIR") {
        return dir;
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("model-router")
}

/// 用户主目录：客户端配置文件（`~/.claude` 等）都相对于它。
pub fn client_home_dir() -> Option<PathBuf> {
    if let Some(dir) = directory_override("MODEL_ROUTER_HOME") {
        return Some(dir);
    }
    dirs::home_dir()
}

/// Windows 版 Claude Desktop 的 3P 配置目录；测试时与真实 LocalAppData 隔离。
pub(crate) fn claude_desktop_3p_dir() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    if let Some(dir) = directory_override("MODEL_ROUTER_HOME") {
        return Some(dir.join("AppData").join("Local").join("Claude-3p"));
    }
    dirs::data_local_dir().map(|dir| dir.join("Claude-3p"))
}

pub fn config_file_path() -> PathBuf {
    app_data_dir().join("config.toml")
}

pub fn settings_file_path() -> PathBuf {
    app_data_dir().join("desktop-settings.json")
}

/// 滚动日志目录：`<app data>/logs`。
pub fn log_dir() -> PathBuf {
    app_data_dir().join("logs")
}

pub fn default_starter_config() -> Config {
    Config {
        server: ServerConfig {
            listen: "127.0.0.1:8787".to_string(),
            token_env: "ROUTER_LOCAL_TOKEN".to_string(),
            token_source: SecretSource::EnvOrKeyring,
            responses: true,
            messages: true,
            ..ServerConfig::default()
        },
        providers: vec![
            ProviderConfig {
                name: "openai-responses".to_string(),
                base_url: "https://api.openai.com/v1".to_string(),
                protocol: Protocol::Responses,
                api_key_env: "OPENAI_API_KEY".to_string(),
                secret_source: SecretSource::EnvOrKeyring,
                auth_mode: None,
                allow_insecure_loopback: false,
                default_anthropic_version: None,
                user_agent: None,
            },
            ProviderConfig {
                name: "anthropic-messages".to_string(),
                base_url: "https://api.anthropic.com/v1".to_string(),
                protocol: Protocol::Messages,
                api_key_env: "ANTHROPIC_API_KEY".to_string(),
                secret_source: SecretSource::EnvOrKeyring,
                auth_mode: None,
                allow_insecure_loopback: false,
                default_anthropic_version: Some("2023-06-01".to_string()),
                user_agent: None,
            },
        ],
        models: vec![
            ModelConfig {
                provider: "openai-responses".to_string(),
                id: "gpt-4.1-mini".to_string(),
                tier: None,
                reasoning_effort: None,
                context_window: 1_000_000,
                max_output_tokens: 32_768,
                capabilities: Capabilities {
                    text: true,
                    function_tools: true,
                    images: true,
                    structured_output: true,
                    upstream_state: true,
                },
                input_price_per_million_usd: Some(0.40),
                output_price_per_million_usd: Some(1.60),
                cache_read_price_per_million_usd: Some(0.10),
                cache_write_price_per_million_usd: None,
            },
            ModelConfig {
                provider: "openai-responses".to_string(),
                id: "gpt-5".to_string(),
                tier: None,
                reasoning_effort: None,
                context_window: 400_000,
                max_output_tokens: 65_536,
                capabilities: Capabilities {
                    text: true,
                    function_tools: true,
                    images: true,
                    structured_output: true,
                    upstream_state: true,
                },
                input_price_per_million_usd: Some(1.25),
                output_price_per_million_usd: Some(10.00),
                cache_read_price_per_million_usd: Some(0.125),
                cache_write_price_per_million_usd: None,
            },
            ModelConfig {
                provider: "anthropic-messages".to_string(),
                id: "claude-haiku-4-5".to_string(),
                tier: None,
                reasoning_effort: None,
                context_window: 200_000,
                max_output_tokens: 16_384,
                capabilities: Capabilities {
                    text: true,
                    function_tools: true,
                    images: true,
                    structured_output: false,
                    upstream_state: true,
                },
                input_price_per_million_usd: Some(1.00),
                output_price_per_million_usd: Some(5.00),
                cache_read_price_per_million_usd: Some(0.10),
                cache_write_price_per_million_usd: Some(1.25),
            },
            ModelConfig {
                provider: "anthropic-messages".to_string(),
                id: "claude-opus-4-1".to_string(),
                tier: None,
                reasoning_effort: None,
                context_window: 200_000,
                max_output_tokens: 32_768,
                capabilities: Capabilities {
                    text: true,
                    function_tools: true,
                    images: true,
                    structured_output: false,
                    upstream_state: true,
                },
                input_price_per_million_usd: Some(15.00),
                output_price_per_million_usd: Some(75.00),
                cache_read_price_per_million_usd: Some(1.50),
                cache_write_price_per_million_usd: Some(18.75),
            },
        ],
        route_groups: Vec::new(),
        routing: RoutingConfig {
            basic_routing: Some(BasicRoutingConfig {
                flash: vec![
                    RouteMember {
                        provider: "openai-responses".into(),
                        id: "gpt-4.1-mini".into(),
                    },
                    RouteMember {
                        provider: "anthropic-messages".into(),
                        id: "claude-haiku-4-5".into(),
                    },
                ],
                flagship: vec![
                    RouteMember {
                        provider: "openai-responses".into(),
                        id: "gpt-5".into(),
                    },
                    RouteMember {
                        provider: "anthropic-messages".into(),
                        id: "claude-opus-4-1".into(),
                    },
                ],
            }),
            ..RoutingConfig::default()
        },
    }
}

/// 配置文件解析失败时的结果：界面上显示的默认配置，以及给用户看的警告。
#[derive(Debug, Clone)]
pub struct ConfigLoadOutcome {
    pub config: Config,
    pub warning: Option<String>,
    /// 解析失败时原文件的备份路径。为真时界面不得用默认配置覆盖原文件。
    pub corrupt_backup: Option<std::path::PathBuf>,
}

/// 解析失败时先把原文件备份，再返回默认配置。
///
/// 旧版打开新版写下的配置会被 `deny_unknown_fields` 整份拒绝；若此时界面以默认
/// 配置启动、用户随手保存一次，原文件就不可恢复地丢了。因此解析失败一律先备份
/// 原文件，并在返回值里标明"这是损坏状态"，由 `DesktopState` 拒绝覆盖。
pub fn load_or_init_config_outcome() -> ConfigLoadOutcome {
    let path = config_file_path();
    if path.exists() {
        match Config::from_file(&path) {
            Ok(cfg) => {
                return ConfigLoadOutcome {
                    config: cfg,
                    warning: None,
                    corrupt_backup: None,
                }
            }
            Err(err) => {
                let backup = backup_corrupt_config(&path).ok();
                let backup_note = match &backup {
                    Some(p) => format!("原文件已复制备份到 {}。", p.display()),
                    None => "备份原文件失败，原文件保持不变。".to_string(),
                };
                return ConfigLoadOutcome {
                    config: default_starter_config(),
                    warning: Some(format!(
                        "读取配置文件失败 ({}): {err}。{backup_note}界面正在使用内置默认配置；为保护原文件，保存功能已锁定，请先修复原文件或从备份恢复。",
                        path.display()
                    )),
                    corrupt_backup: Some(backup.unwrap_or_else(|| path.clone())),
                };
            }
        }
    }
    let starter = default_starter_config();
    let _ = save_config_atomic(&path, &starter);
    ConfigLoadOutcome {
        config: starter,
        warning: None,
        corrupt_backup: None,
    }
}

/// 把无法解析的配置文件复制一份到 `config.toml.corrupt-<unix_ms>`，原文件保留。
///
/// 复制而不是改名，是为了让用户仍能在原路径上修复配置；界面侧只要拒绝保存，
/// 默认配置就永远不会盖掉这份内容。
fn backup_corrupt_config(path: &Path) -> Result<PathBuf, String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let backup = path.with_file_name(format!("config.toml.corrupt-{stamp}"));
    fs::copy(path, &backup).map_err(|e| {
        format!(
            "备份损坏配置失败 ({} → {}): {e}",
            path.display(),
            backup.display()
        )
    })?;
    Ok(backup)
}

pub fn save_config_atomic(path: &Path, config: &Config) -> Result<(), String> {
    let toml_text = config.to_toml_string().map_err(|e| e.to_string())?;
    atomic_write(path, toml_text.as_bytes())
        .map_err(|e| format!("保存配置文件失败 ({}): {e}", path.display()))
}

/// 「应用设置」的加载结果：解析失败时返回默认值，但绝不静默——失败原因与
/// 备份路径都会带回给调用方展示。
#[derive(Debug, Clone)]
pub struct SettingsLoadOutcome {
    pub settings: AppSettings,
    /// 解析失败时的说明（含备份路径）。为 `None` 表示一切正常。
    pub warning: Option<String>,
}

pub fn load_settings() -> AppSettings {
    load_settings_outcome().settings
}

pub fn load_settings_outcome() -> SettingsLoadOutcome {
    let path = settings_file_path();
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return SettingsLoadOutcome {
                settings: AppSettings::default(),
                warning: None,
            }
        }
        Err(err) => {
            return SettingsLoadOutcome {
                settings: AppSettings::default(),
                warning: Some(format!(
                    "读取应用设置失败 ({}): {err}。本次使用默认设置。",
                    path.display()
                )),
            }
        }
    };

    match parse_settings(&raw) {
        Ok((settings, unknown_theme)) => SettingsLoadOutcome {
            settings,
            warning: unknown_theme.map(|value| {
                format!("应用设置中的 theme 值 '{value}' 无法识别，已回落到「跟随系统」。")
            }),
        },
        Err(err) => {
            // 损坏的设置里可能包含 autostart_gateway=false 等会直接影响已接入客户端的
            // 状态；先备份原件再回退默认值，用户仍可手工找回。
            let backup = backup_settings(&path).ok();
            let note = match &backup {
                Some(p) => format!("原文件已复制备份到 {}。", p.display()),
                None => "备份原文件失败，原文件保持不变。".to_string(),
            };
            SettingsLoadOutcome {
                settings: AppSettings::default(),
                warning: Some(format!(
                    "应用设置解析失败 ({}): {err}。{note}本次使用默认设置（网关将自动启动）。",
                    path.display()
                )),
            }
        }
    }
}

/// Parses settings, tolerating an unknown `theme` string by falling back to
/// `System` and reporting the raw value.
fn parse_settings(raw: &str) -> Result<(AppSettings, Option<String>), String> {
    match serde_json::from_str::<AppSettings>(raw) {
        Ok(settings) => Ok((settings, None)),
        Err(err) => {
            // Retry with the theme field neutralized to see if it alone was the
            // problem; if so, keep every other value and warn about the theme.
            let mut value: serde_json::Value =
                serde_json::from_str(raw).map_err(|_| format!("不是合法的 JSON: {err}"))?;
            let bad_theme = value
                .get("theme")
                .and_then(|t| t.as_str())
                .filter(|t| !matches!(*t, "system" | "light" | "dark"))
                .map(str::to_string);
            match bad_theme {
                Some(bad) => {
                    if let Some(obj) = value.as_object_mut() {
                        obj.remove("theme");
                    }
                    let settings = serde_json::from_value::<AppSettings>(value)
                        .map_err(|e| format!("字段类型不符: {e}"))?;
                    Ok((settings, Some(bad)))
                }
                None => Err(err.to_string()),
            }
        }
    }
}

fn backup_settings(path: &Path) -> Result<PathBuf, String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let backup = path.with_file_name(format!("desktop-settings.json.corrupt-{stamp}"));
    fs::copy(path, &backup).map_err(|e| {
        format!(
            "备份应用设置失败 ({} → {}): {e}",
            path.display(),
            backup.display()
        )
    })?;
    Ok(backup)
}

pub fn save_settings(settings: &AppSettings) -> Result<(), String> {
    let path = settings_file_path();
    let json =
        serde_json::to_string_pretty(settings).map_err(|e| format!("序列化应用设置失败: {e}"))?;
    // 原子写：断电或写到一半不会再让 close_to_tray / autostart_gateway 复位。
    atomic_write(&path, json.as_bytes())
        .map_err(|e| format!("保存应用设置失败 ({}): {e}", path.display()))
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// tmp + fsync + rename，与客户端接入写配置的做法一致。
fn atomic_write(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建目录失败 ({}): {e}", parent.display()))?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("settings");
    let tmp = path.with_file_name(format!(
        ".{file_name}.{}.{}.mr.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(content)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::AppSettings;

    #[test]
    fn corrupt_config_is_copied_aside_and_flagged() {
        // 只用临时目录；不碰真实主目录里的客户端/网关配置。
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis();
        let dir =
            std::env::temp_dir().join(format!("mr_corrupt_cfg_{}_{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        // 带未知字段：旧版 `deny_unknown_fields` 会整份拒绝。
        let original = "[server]\nlisten = \"127.0.0.1:8787\"\nfuture_field = true\n";
        std::fs::write(&path, original).unwrap();

        let backup =
            super::backup_corrupt_config(&path).expect("corrupt config must be copied aside");
        assert!(backup.exists(), "backup file must exist");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            original,
            "original file must be left untouched"
        );
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            original,
            "backup must preserve the exact content"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn older_settings_files_default_to_gateway_autostart() {
        // 老版本写下的 desktop-settings.json 没有 autostart_gateway 字段；
        // 升级后网关必须默认自动启动，否则已接入的客户端会直接失联。
        let old = r#"{"close_to_tray": false, "theme": "dark"}"#;
        let parsed: AppSettings = serde_json::from_str(old).expect("older settings must parse");
        assert!(parsed.autostart_gateway);
        assert!(!parsed.close_to_tray);
        assert_eq!(parsed.theme, super::Theme::Dark);

        let missing_theme = r#"{}"#;
        let defaults: AppSettings = serde_json::from_str(missing_theme).expect("empty settings");
        assert!(defaults.autostart_gateway);
        assert!(defaults.close_to_tray);
    }

    /// 未知 theme 值（例如手改成 "Dark"）回落 System，并报告原始值。
    #[test]
    fn unknown_theme_falls_back_and_is_reported() {
        use super::Theme;
        let raw = r#"{"close_to_tray": false, "theme": "Dark", "autostart_gateway": false}"#;
        let (settings, bad_theme) = super::parse_settings(raw).expect("other keys must survive");
        assert_eq!(bad_theme.as_deref(), Some("Dark"));
        assert_eq!(settings.theme, Theme::System);
        assert!(!settings.close_to_tray);
        assert!(!settings.autostart_gateway, "unrelated values must be kept");

        // 已知值照常解析。
        let (dark, none) = super::parse_settings(r#"{"theme": "dark"}"#).expect("valid settings");
        assert_eq!(dark.theme, Theme::Dark);
        assert!(none.is_none());
    }

    /// 设置文件用原子写：写坏后不会留下半截文件，且能完整读回。
    #[test]
    fn settings_round_trip_is_atomic() {
        use super::{AppSettings, Theme};
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("mr_settings_{}_{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("desktop-settings.json");

        let settings = AppSettings {
            close_to_tray: false,
            theme: Theme::Light,
            autostart_gateway: false,
        };
        let json = serde_json::to_vec(&settings).unwrap();
        super::atomic_write(&path, &json).unwrap();
        let read_back: AppSettings =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(read_back, settings);
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            1,
            "no temp file may be left behind"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 损坏的设置文件：解析失败会先复制备份。
    #[test]
    fn corrupt_settings_are_backed_up() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("mr_bad_settings_{nonce}"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("desktop-settings.json");
        std::fs::write(&path, b"{ not json").unwrap();
        let backup = super::backup_settings(&path).expect("backup must be created");
        assert_eq!(std::fs::read(&backup).unwrap(), b"{ not json");
        assert_eq!(std::fs::read(&path).unwrap(), b"{ not json");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 多个写入者同时保存设置：每次写入都必须是完整文件，最终内容必须是
    /// 某一次写入的完整结果，且不留下任何临时文件（P2-18 的并发侧）。
    #[test]
    fn concurrent_settings_writes_never_leave_torn_files() {
        use super::{AppSettings, Theme};
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("mr_conc_settings_{nonce}"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("desktop-settings.json");

        let expected: Vec<Vec<u8>> = [true, false]
            .iter()
            .flat_map(|&close| [Theme::Light, Theme::Dark].map(move |theme| (close, theme)))
            .map(|(close_to_tray, theme)| {
                serde_json::to_vec(&AppSettings {
                    close_to_tray,
                    theme,
                    autostart_gateway: close_to_tray,
                })
                .unwrap()
            })
            .collect();

        std::thread::scope(|s| {
            for round in 0..8 {
                for payload in &expected {
                    let path = path.clone();
                    s.spawn(move || {
                        for _ in 0..25 {
                            super::atomic_write(&path, payload).unwrap();
                        }
                        round
                    });
                }
            }
        });

        let final_bytes = std::fs::read(&path).unwrap();
        assert!(
            expected.iter().any(|e| e == &final_bytes),
            "final settings file must be exactly one complete write"
        );
        let parsed: AppSettings = serde_json::from_slice(&final_bytes).expect("must parse");
        assert!(parsed.autostart_gateway == parsed.close_to_tray);
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n != "desktop-settings.json")
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
