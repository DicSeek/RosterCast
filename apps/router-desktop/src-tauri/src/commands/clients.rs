use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::client_claude_desktop as claude_desktop;
use crate::client_import::{self, Endpoints, ImportClient, RouteGroupModel};

use serde::{Deserialize, Serialize};
use tauri::State;

use router_core::affinity::sha256_hex;
use router_core::config::{Config, Protocol, Tier};
use router_core::controller::GatewayStatus;
use router_core::secrets::SecretProvider;

use crate::mock_server::MockDemoStatus;
use crate::storage::{app_data_dir, client_home_dir};

use super::diagnostics::{check_windows_appx, detect_cli, CliProbe};
use super::{ClientDetectionCache, ClientDetectionCacheKey, DesktopState, CLIENT_DETECTION_TTL};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientDetectionItem {
    pub id: String,
    pub name: String,
    pub installed: bool,
    pub detected_detail: String,
    pub required_protocol: Protocol,
    pub endpoint_ready: bool,
    pub tiers_ready: bool,
    /// 是否支持一键导入（存在可写的本地配置文件且协议匹配）。
    pub importable: bool,
    /// 一键导入的目标配置文件路径。
    pub config_path: Option<String>,
    /// 当前配置是否已指向本网关。
    pub imported: bool,
    /// 是否存在可回滚的导入备份。
    pub has_backup: bool,
    /// 是否存在当前接入的元数据（即使备份已被手动删除）。
    pub managed: bool,
    /// 客户端里写入的令牌是否仍与当前本机网关令牌一致。
    pub auth_current: bool,
    /// 客户端配置当前指向的 Base URL；`None` 表示未配置自定义地址。
    pub points_to: Option<String>,
    /// 客户端当前选用的模型/别名（仅用于展示）。
    pub model: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientAccessData {
    pub detections: Vec<ClientDetectionItem>,
    pub snippets: Vec<ClientSnippet>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSnippet {
    pub id: String,
    pub title: String,
    pub protocol: Protocol,
    /// 协议的展示名，如 `Messages`、`Responses`、`Chat Completions`。
    pub protocol_label: String,
    pub base_url: String,
    pub recommended_models: Vec<String>,
    pub config_snippet: String,
    pub notes: String,
    pub rollback: String,
}

async fn coherent_client_snapshot(state: &DesktopState) -> (Config, GatewayStatus, MockDemoStatus) {
    // A save can reload the controller between two reads. Retry until the config
    // seen before and after the status query is the same snapshot.
    for _ in 0..3 {
        let cfg = state.controller.config_snapshot();
        let status = state.controller.status().await;
        let mock = state.mock_server.status().await;
        let latest = state.controller.config_snapshot();
        if cfg == latest {
            return (cfg, status, mock);
        }
    }
    let cfg = state.controller.config_snapshot();
    let status = state.controller.status().await;
    let mock = state.mock_server.status().await;
    (cfg, status, mock)
}

/// 让客户端探测缓存失效。任何改变客户端配置文件或探测输入的操作都必须调用。
fn invalidate_client_detection_cache(state: &DesktopState) {
    *state
        .client_detection_cache
        .write()
        .expect("detection cache lock") = None;
}

/// 强制重新探测本机客户端（绕过 TTL 缓存），供「重新检测」按钮使用。
#[tauri::command]
pub async fn refresh_client_access(
    state: State<'_, DesktopState>,
) -> Result<ClientAccessData, String> {
    invalidate_client_detection_cache(&state);
    load_client_access(state).await
}

#[tauri::command]
pub async fn load_client_access(
    state: State<'_, DesktopState>,
) -> Result<ClientAccessData, String> {
    let (cfg, status, mock) = coherent_client_snapshot(&state).await;
    let addr = client_listen_addr(&cfg, status.listen_addr.as_deref());
    let token_fingerprint = state
        .secrets
        .get_secret_with_source(&cfg.server.token_env, cfg.server.token_source)
        .map(|secret| sha256_hex(secret.expose().as_bytes()));
    let key = ClientDetectionCacheKey {
        cfg: cfg.clone(),
        addr: addr.clone(),
        token_fingerprint: token_fingerprint.clone(),
    };
    let cached = state
        .client_detection_cache
        .read()
        .expect("detection cache lock")
        .as_ref()
        .filter(|c| c.at.elapsed() < CLIENT_DETECTION_TTL && c.key == key)
        .map(|c| c.detections.clone());

    let detections = match cached {
        Some(hit) => hit,
        None => {
            let cfg_for_detection = cfg.clone();
            let addr_for_detection = addr.clone();
            let fresh = tokio::task::spawn_blocking(move || {
                detect_local_clients_sync(
                    &cfg_for_detection,
                    &addr_for_detection,
                    token_fingerprint.as_deref(),
                )
            })
            .await
            .map_err(|e| format!("检测本机客户端失败: {e}"))?;
            *state
                .client_detection_cache
                .write()
                .expect("detection cache lock") = Some(ClientDetectionCache {
                at: Instant::now(),
                key,
                detections: fresh.clone(),
            });
            fresh
        }
    };
    let snippets = render_client_snippets(&cfg, &addr, mock.active);
    Ok(ClientAccessData {
        detections,
        snippets,
    })
}

#[tauri::command]
pub async fn detect_local_clients(
    state: State<'_, DesktopState>,
) -> Result<Vec<ClientDetectionItem>, String> {
    Ok(load_client_access(state).await?.detections)
}

fn detect_local_clients_sync(
    cfg: &Config,
    addr: &str,
    token_fingerprint: Option<&str>,
) -> Vec<ClientDetectionItem> {
    let has_tiers = |proto: Protocol| {
        let mut flash = false;
        let mut flagship = false;
        for (tier, ready) in [(Tier::Flash, &mut flash), (Tier::Flagship, &mut flagship)] {
            *ready = cfg
                .effective_basic_tier_models(tier)
                .into_iter()
                .any(|model| {
                    model.capabilities.text
                        && cfg
                            .provider_by_name(&model.provider)
                            .is_some_and(|provider| provider.protocol == proto)
                });
        }
        flash && flagship
    };
    // Messages 入口可以由 Responses 上游代答。显式 route/<id> 也可在没有
    // 双层 Tier 的配置中服务客户端，因此分别保留 Tier 提示与实际入口就绪状态。
    let messages_tiers_capable = || has_tiers(Protocol::Messages) || has_tiers(Protocol::Responses);
    let messages_client_capable = || {
        messages_tiers_capable()
            || cfg.route_groups.iter().any(|group| {
                group.enabled && route_group_has_compatible_member(cfg, group, "claude-code")
            })
    };

    let home = client_home_dir().unwrap_or_else(|| std::path::PathBuf::from("."));
    let appdata = std::env::var_os("APPDATA").map(std::path::PathBuf::from);
    let local_appdata = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);

    let npm_dir = appdata.as_ref().map(|a| a.join("npm"));
    let mut codex_candidates = vec![home.join(".local").join("bin").join("codex.exe")];
    let mut claude_candidates = vec![
        home.join(".local").join("bin").join("claude.exe"),
        home.join(".claude").join("local").join("claude.exe"),
    ];
    let mut gemini_candidates = Vec::new();
    if let Some(npm) = &npm_dir {
        codex_candidates.push(npm.join("codex.cmd"));
        claude_candidates.push(npm.join("claude.cmd"));
        gemini_candidates.push(npm.join("gemini.cmd"));
    }
    // 其它常见包管理器的全局 bin 目录（Windows + macOS/Unix）。
    let mut extra_bin_dirs = vec![
        home.join(".bun").join("bin"),
        home.join(".local").join("bin"),
        home.join(".npm-global").join("bin"),
    ];
    #[cfg(target_os = "macos")]
    {
        extra_bin_dirs.push(std::path::PathBuf::from("/opt/homebrew/bin"));
        extra_bin_dirs.push(std::path::PathBuf::from("/usr/local/bin"));
    }
    if let Some(l) = &local_appdata {
        extra_bin_dirs.push(l.join("Volta").join("bin"));
        extra_bin_dirs.push(l.join("pnpm"));
    }
    for dir in &extra_bin_dirs {
        codex_candidates.push(dir.join("codex"));
        codex_candidates.push(dir.join("codex.exe"));
        codex_candidates.push(dir.join("codex.cmd"));
        claude_candidates.push(dir.join("claude"));
        claude_candidates.push(dir.join("claude.exe"));
        claude_candidates.push(dir.join("claude.cmd"));
        gemini_candidates.push(dir.join("gemini"));
        gemini_candidates.push(dir.join("gemini.exe"));
        gemini_candidates.push(dir.join("gemini.cmd"));
    }

    // 并行探测：每个 CLI 的版本查询与 Appx 查询互不阻塞，单项超时不会拖垮整页。
    let (codex_cli, claude_cli, gemini_cli, dsh, codex_appx, claude_appx, ag_cli, oc_cli) =
        std::thread::scope(|s| {
            let codex = s.spawn(|| detect_cli("codex", &codex_candidates));
            let claude = s.spawn(|| detect_cli("claude", &claude_candidates));
            let gemini = s.spawn(|| detect_cli("gemini", &gemini_candidates));
            let dsh =
                s.spawn(|| detect_cli("deepseek-harness", &[]).or_else(|| detect_cli("dsh", &[])));
            let codex_appx = s.spawn(|| check_windows_appx("OpenAI.Codex"));
            let claude_appx = s.spawn(|| check_windows_appx("Claude"));
            let ag = s.spawn(|| detect_cli("antigravity", &[]).or_else(|| detect_cli("agy", &[])));
            let oc = s.spawn(|| detect_cli("opencode", &[]));
            (
                codex.join().ok().flatten(),
                claude.join().ok().flatten(),
                gemini.join().ok().flatten(),
                dsh.join().ok().flatten(),
                codex_appx.join().ok().flatten(),
                claude_appx.join().ok().flatten(),
                ag.join().ok().flatten(),
                oc.join().ok().flatten(),
            )
        });

    let claude_desktop_exe = local_appdata
        .as_ref()
        .map(|l| l.join("AnthropicClaude").join("claude.exe"))
        .filter(|p| p.exists());

    let backup_root = client_backup_root();
    let desktop_root = crate::storage::claude_desktop_3p_dir();
    let desktop_3p = desktop_root.as_deref().is_some_and(claude_desktop::is_3p);
    let desktop_inspection = desktop_root
        .as_deref()
        .map(|root| claude_desktop::inspect(root, &backup_root, addr, token_fingerprint));
    let import_meta = |client: ImportClient| {
        let inspected =
            client_import::inspect_client(client, &home, &backup_root, addr, token_fingerprint);
        (
            Some(client.config_path(&home).display().to_string()),
            inspected.status,
            inspected.has_backup,
            inspected.managed,
            inspected.auth_current,
        )
    };

    // Antigravity 是 GUI 应用（带 CLI），以可执行文件或配置目录为准。
    let ag_dir = home.join(".antigravity");
    let ag_installed = ag_cli.is_some()
        || ag_dir.exists()
        || local_appdata
            .as_ref()
            .map(|l| l.join("Programs").join("Antigravity").exists())
            .unwrap_or(false);
    // OpenCode 只有 CLI；配置目录存在说明至少运行过一次。
    let oc_dir = home.join(".config").join("opencode");
    let oc_installed = oc_cli.is_some() || oc_dir.exists();

    let cli_detail =
        |found: &Option<CliProbe>, dir: &Path, dir_label: &str, missing: &str| match found {
            Some(p) => p.detail.clone(),
            None if dir.exists() => {
                format!("检测到配置目录 {dir_label}（PATH 中未找到可执行文件）")
            }
            None => missing.to_string(),
        };

    let codex_dir = home.join(".codex");
    let claude_dir = home.join(".claude");
    let gemini_dir = home.join(".gemini");

    let (cx_path, cx_st, cx_bak, cx_managed, cx_auth) =
        import_meta(crate::client_import::ImportClient::CodexCli);
    let (cc_path, cc_st, cc_bak, cc_managed, cc_auth) =
        import_meta(crate::client_import::ImportClient::ClaudeCode);
    let (ag_path, ag_st, ag_bak, ag_managed, ag_auth) =
        import_meta(crate::client_import::ImportClient::Antigravity);
    let (oc_path, oc_st, oc_bak, oc_managed, oc_auth) =
        import_meta(crate::client_import::ImportClient::OpenCode);

    vec![
        ClientDetectionItem {
            id: "claude-code".to_string(),
            name: "Claude Code".to_string(),
            installed: claude_cli.is_some() || claude_dir.exists(),
            detected_detail: cli_detail(
                &claude_cli,
                &claude_dir,
                "~/.claude",
                "未在 PATH 或常见安装目录检测到 `claude`",
            ),
            required_protocol: Protocol::Messages,
            endpoint_ready: cfg.server.messages && messages_client_capable(),
            tiers_ready: messages_tiers_capable(),
            importable: true,
            config_path: cc_path,
            imported: cc_st.imported,
            has_backup: cc_bak,
            managed: cc_managed,
            auth_current: cc_auth,
            points_to: cc_st.points_to,
            model: cc_st.model,
        },
        ClientDetectionItem {
            id: "codex-cli".to_string(),
            name: "Codex CLI".to_string(),
            installed: codex_cli.is_some() || codex_dir.exists(),
            detected_detail: cli_detail(
                &codex_cli,
                &codex_dir,
                "~/.codex",
                "未在 PATH 或常见安装目录检测到 `codex`",
            ),
            required_protocol: Protocol::Responses,
            endpoint_ready: cfg.server.responses,
            tiers_ready: has_tiers(Protocol::Responses),
            importable: true,
            config_path: cx_path.clone(),
            imported: cx_st.imported,
            has_backup: cx_bak,
            managed: cx_managed,
            auth_current: cx_auth,
            points_to: cx_st.points_to.clone(),
            model: cx_st.model.clone(),
        },
        ClientDetectionItem {
            id: "antigravity".to_string(),
            name: "Antigravity".to_string(),
            installed: ag_installed,
            detected_detail: match (&ag_cli, ag_dir.exists()) {
                (Some(p), _) => p.detail.clone(),
                (None, true) => {
                    "检测到配置目录 ~/.antigravity（PATH 中未找到可执行文件）".to_string()
                }
                (None, false) => "未检测到 Antigravity".to_string(),
            },
            required_protocol: Protocol::Responses,
            endpoint_ready: cfg.server.chat_enabled(),
            tiers_ready: has_tiers(Protocol::Responses) || has_tiers(Protocol::Messages),
            importable: true,
            config_path: ag_path,
            imported: ag_st.imported,
            has_backup: ag_bak,
            managed: ag_managed,
            auth_current: ag_auth,
            points_to: ag_st.points_to,
            model: ag_st.model,
        },
        ClientDetectionItem {
            id: "opencode".to_string(),
            name: "OpenCode".to_string(),
            installed: oc_installed,
            detected_detail: cli_detail(
                &oc_cli,
                &oc_dir,
                "~/.config/opencode",
                "未在 PATH 检测到 `opencode`",
            ),
            required_protocol: Protocol::Responses,
            endpoint_ready: cfg.server.chat_enabled(),
            tiers_ready: has_tiers(Protocol::Responses) || has_tiers(Protocol::Messages),
            importable: true,
            config_path: oc_path,
            imported: oc_st.imported,
            has_backup: oc_bak,
            managed: oc_managed,
            auth_current: oc_auth,
            points_to: oc_st.points_to,
            model: oc_st.model,
        },
        ClientDetectionItem {
            id: "codex-desktop".to_string(),
            name: "Codex Windows 桌面版".to_string(),
            installed: codex_appx.is_some(),
            detected_detail: codex_appx
                .unwrap_or_else(|| "未检测到 OpenAI.Codex 桌面包".to_string()),
            required_protocol: Protocol::Responses,
            endpoint_ready: cfg.server.responses,
            tiers_ready: has_tiers(Protocol::Responses),
            importable: true,
            config_path: cx_path,
            imported: cx_st.imported,
            has_backup: cx_bak,
            managed: cx_managed,
            auth_current: cx_auth,
            points_to: cx_st.points_to,
            model: cx_st.model,
        },
        ClientDetectionItem {
            id: claude_desktop::ID.to_string(),
            name: "Claude Desktop (3P 网关)".to_string(),
            installed: claude_appx.is_some() || claude_desktop_exe.is_some() || desktop_3p,
            detected_detail: match (claude_appx, claude_desktop_exe, desktop_3p) {
                (Some(a), _, _) => a,
                (None, Some(p), _) => format!("已安装：{}", p.display()),
                (None, None, true) => "检测到 Claude Desktop 3P 配置".to_string(),
                _ => "未检测到 Claude 桌面端".to_string(),
            },
            required_protocol: Protocol::Messages,
            endpoint_ready: cfg.server.messages && messages_client_capable(),
            tiers_ready: messages_tiers_capable(),
            importable: desktop_3p,
            config_path: desktop_root
                .as_deref()
                .map(|root| claude_desktop::index_path(root).display().to_string()),
            imported: desktop_3p
                && desktop_inspection
                    .as_ref()
                    .is_some_and(|d| d.status.imported),
            has_backup: desktop_inspection.as_ref().is_some_and(|d| d.has_backup),
            managed: desktop_inspection.as_ref().is_some_and(|d| d.managed),
            auth_current: desktop_inspection.as_ref().is_none_or(|d| d.auth_current),
            points_to: desktop_inspection
                .as_ref()
                .and_then(|d| d.status.points_to.clone()),
            model: desktop_inspection.and_then(|d| d.status.model),
        },
        ClientDetectionItem {
            id: "gemini-cli".to_string(),
            name: "Gemini CLI".to_string(),
            installed: gemini_cli.is_some() || gemini_dir.exists(),
            detected_detail: cli_detail(
                &gemini_cli,
                &gemini_dir,
                "~/.gemini",
                "未在 PATH 或常见安装目录检测到 `gemini`",
            ),
            required_protocol: Protocol::Responses,
            endpoint_ready: false,
            tiers_ready: false,
            importable: false,
            config_path: None,
            imported: false,
            has_backup: false,
            managed: false,
            auth_current: true,
            points_to: None,
            model: None,
        },
        ClientDetectionItem {
            id: "deepseek-harness".to_string(),
            name: "DeepSeek Harness".to_string(),
            installed: dsh.is_some(),
            detected_detail: dsh
                .map(|p| p.detail)
                .unwrap_or_else(|| "未在 PATH 检测到 deepseek-harness 或 dsh".to_string()),
            required_protocol: Protocol::Responses,
            endpoint_ready: cfg.server.responses,
            tiers_ready: has_tiers(Protocol::Responses),
            importable: false,
            config_path: None,
            imported: false,
            has_backup: false,
            managed: false,
            auth_current: true,
            points_to: None,
            model: None,
        },
    ]
}

// ---------------------------------------------------------------------------
// 客户端接入开关：打开即写入（先备份），关闭即恢复
// ---------------------------------------------------------------------------

fn client_backup_root() -> std::path::PathBuf {
    app_data_dir().join("client-backups")
}

/// 网关地址与本机令牌。令牌只在后端使用，不会返回前端。
async fn import_context(state: &DesktopState) -> Result<(Config, String, String), String> {
    let (cfg, status, mock) = coherent_client_snapshot(state).await;
    if mock.active {
        return Err("演示模式不会写入真实客户端配置，请先退出演示模式".into());
    }
    let addr = client_listen_addr(&cfg, status.listen_addr.as_deref());
    let token = state
        .secrets
        .get_secret_with_source(&cfg.server.token_env, cfg.server.token_source)
        .ok_or_else(|| {
            format!(
                "本机网关令牌（{}）尚未配置，请先在「客户端接入」页生成随机令牌或手动设置",
                cfg.server.token_env
            )
        })?;
    Ok((cfg, addr, token.expose().to_string()))
}

enum ImportTarget {
    Single(ImportClient, PathBuf),
    ClaudeDesktop(PathBuf),
}

fn route_protocols_for_client(client_id: &str) -> &'static [Protocol] {
    if matches!(client_id, "codex-cli" | "codex-desktop") {
        &[Protocol::Responses]
    } else {
        // Messages and Chat ingress can bridge either supported upstream wire.
        &[Protocol::Messages, Protocol::Responses]
    }
}

fn route_group_has_compatible_member(
    cfg: &Config,
    group: &router_core::config::RouteGroup,
    client_id: &str,
) -> bool {
    let protocols = route_protocols_for_client(client_id);
    group.members.iter().any(|member| {
        cfg.models
            .iter()
            .any(|model| model.provider == member.provider && model.id == member.id)
            && cfg
                .provider_by_name(&member.provider)
                .is_some_and(|provider| protocols.contains(&provider.protocol))
    })
}

fn resolve_target_model(
    cfg: &Config,
    client_id: &str,
    requested: Option<&str>,
) -> Result<(String, Vec<RouteGroupModel>), String> {
    let enabled_groups: Vec<_> = cfg
        .route_groups
        .iter()
        .filter(|group| group.enabled)
        .map(|group| RouteGroupModel {
            id: group.id.clone(),
            name: group.name.clone(),
        })
        .collect();

    let target = match requested {
        None | Some("auto") => "auto".to_string(),
        Some(value) => {
            let Some(group_id) = value.strip_prefix("route/") else {
                return Err("默认模型仅支持 auto 或 route/<组id>".into());
            };
            let group = cfg
                .route_groups
                .iter()
                .find(|group| group.id == group_id)
                .ok_or_else(|| format!("路由组「{group_id}」不存在于当前配置"))?;
            if !group.enabled {
                return Err(format!("路由组「{}」已停用，不能设为默认模型", group.name));
            }
            if !route_group_has_compatible_member(cfg, group, client_id) {
                let explanation = if matches!(client_id, "codex-cli" | "codex-desktop") {
                    "Codex 需要至少一个 Responses 协议成员"
                } else {
                    "该客户端需要至少一个可服务 Messages 或 Chat Completions 入站协议的成员"
                };
                return Err(format!(
                    "路由组「{}」没有兼容成员：{explanation}",
                    group.name
                ));
            }
            value.to_string()
        }
    };
    Ok((target, enabled_groups))
}

fn import_target(client_id: &str) -> Result<ImportTarget, String> {
    if client_id == claude_desktop::ID {
        return crate::storage::claude_desktop_3p_dir()
            .map(ImportTarget::ClaudeDesktop)
            .ok_or_else(|| "无法定位 Windows Claude Desktop 3P 配置目录".to_string());
    }
    let client = ImportClient::parse(client_id)
        .ok_or_else(|| format!("客户端 '{client_id}' 暂不支持一键接入"))?;
    let home = client_home_dir().ok_or_else(|| "无法定位客户端配置主目录".to_string())?;
    Ok(ImportTarget::Single(client, home))
}

/// 客户端配置里应写入的网关地址：优先用正在运行的实际监听地址，
/// 网关未运行时回退到配置里的地址。绝不能用空地址冒充本网关。
fn client_listen_addr(cfg: &Config, running_addr: Option<&str>) -> String {
    running_addr
        .filter(|addr| !addr.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| cfg.server.listen.clone())
}

/// 打开开关：备份原配置 → 写入指向本网关的配置。
#[tauri::command]
pub async fn connect_client(
    state: State<'_, DesktopState>,
    client_id: String,
    target_model: Option<String>,
) -> Result<crate::client_import::ImportOutcome, String> {
    let target = import_target(&client_id)?;
    let (cfg, addr, token) = import_context(&state).await?;
    let (target_model, route_groups) =
        resolve_target_model(&cfg, &client_id, target_model.as_deref())?;
    let backup_root = client_backup_root();
    let outcome = tokio::task::spawn_blocking(move || {
        let ep = Endpoints::with_target(&addr, &token, &target_model, route_groups);
        match target {
            ImportTarget::Single(client, home) => {
                client_import::apply(client, &home, &backup_root, &ep)
            }
            ImportTarget::ClaudeDesktop(root) => claude_desktop::apply(&root, &backup_root, &ep),
        }
    })
    .await
    .map_err(|e| format!("执行接入失败: {e}"))??;
    // 接入改写了客户端配置文件，缓存里的 imported/managed/points_to 立即过期。
    invalidate_client_detection_cache(&state);
    Ok(outcome)
}

/// 关闭开关：恢复接入前的配置。
#[tauri::command]
pub async fn disconnect_client(
    state: State<'_, DesktopState>,
    client_id: String,
) -> Result<crate::client_import::RollbackOutcome, String> {
    let target = import_target(&client_id)?;
    let (cfg, status, _mock) = coherent_client_snapshot(&state).await;
    let addr = client_listen_addr(&cfg, status.listen_addr.as_deref());
    let backup_root = client_backup_root();
    let outcome = tokio::task::spawn_blocking(move || match target {
        // 断开不需要令牌，但备份丢失时仍需要地址，才能识别本网关写入的键。
        ImportTarget::Single(client, home) => {
            client_import::rollback(client, &home, &backup_root, &Endpoints::new(&addr, ""))
        }
        ImportTarget::ClaudeDesktop(root) => claude_desktop::rollback(&root, &backup_root),
    })
    .await
    .map_err(|e| format!("执行断开失败: {e}"))??;
    invalidate_client_detection_cache(&state);
    Ok(outcome)
}

#[tauri::command]
pub async fn generate_client_snippets(
    state: State<'_, DesktopState>,
) -> Result<Vec<ClientSnippet>, String> {
    let (cfg, status, mock) = coherent_client_snapshot(&state).await;
    let addr = client_listen_addr(&cfg, status.listen_addr.as_deref());
    Ok(render_client_snippets(&cfg, &addr, mock.active))
}

fn render_client_snippets(cfg: &Config, addr: &str, _mock_active: bool) -> Vec<ClientSnippet> {
    let token_env = &cfg.server.token_env;
    // 明文令牌只从凭据库/环境变量流向客户端配置文件，绝不进入 snippets 或前端。
    let token_placeholder = format!("<网关令牌：环境变量 {token_env} 或凭据库>");
    let base = format!("http://{addr}");
    let base_v1 = format!("http://{addr}/v1");
    let enabled_route_groups: Vec<_> = cfg
        .route_groups
        .iter()
        .filter(|group| group.enabled)
        .collect();
    let mut models = vec!["auto".to_string(), "fast".to_string(), "strong".to_string()];
    models.extend(
        enabled_route_groups
            .iter()
            .map(|group| group.external_model()),
    );
    let opencode_models = {
        let mut entries = vec![
            "\"auto\": {}".to_string(),
            "\"fast\": {}".to_string(),
            "\"strong\": {}".to_string(),
        ];
        for group in &enabled_route_groups {
            let id = serde_json::to_string(&group.external_model()).expect("string serializes");
            let name = serde_json::to_string(&group.name).expect("string serializes");
            entries.push(format!("{id}: {{ \"name\": {name} }}"));
        }
        format!("      \"models\": {{ {} }}", entries.join(", "))
    };
    let snippet = |lines: &[&str]| lines.join("\n");

    // 说明文字：开关直接生效，写入前自动备份。
    let via_toggle =
        "打开右侧开关即可接入：自动备份配置文件后合并写入，关闭开关即恢复接入前的配置。"
            .to_string();
    let rollback = "关闭右侧开关即恢复接入前的备份。".to_string();
    let codex_shared = "Codex CLI 与 Windows 桌面版共用同一份配置和备份；任一处接入或断开都会同时影响两者。接入后请完全退出并重启桌面版，或重新启动 CLI。";
    let codex_snippet = snippet(&[
        "# ~/.codex/config.toml（合并进已有配置，勿整体覆盖）",
        "model = \"auto\"",
        "model_provider = \"model-router\"",
        "",
        "[model_providers.model-router]",
        "name = \"Model Router\"",
        &format!("base_url = \"{base_v1}\""),
        "wire_api = \"responses\"",
        &format!("experimental_bearer_token = \"{token_placeholder}\""),
    ]);

    vec![
        ClientSnippet {
            id: "claude-code".to_string(),
            title: "Claude Code".to_string(),
            protocol: Protocol::Messages,
            protocol_label: "Messages".to_string(),
            base_url: base.clone(),
            recommended_models: models.clone(),
            config_snippet: snippet(&[
                "// ~/.claude/settings.json（合并进已有 env，勿整体覆盖）",
                "{",
                "  \"env\": {",
                &format!("    \"ANTHROPIC_BASE_URL\": \"{base}\","),
                &format!("    \"ANTHROPIC_AUTH_TOKEN\": \"{token_placeholder}\","),
                "    \"ANTHROPIC_MODEL\": \"auto\",",
                "    \"ANTHROPIC_SMALL_FAST_MODEL\": \"fast\",",
                "    \"ANTHROPIC_DEFAULT_HAIKU_MODEL\": \"fast\",",
                "    \"ANTHROPIC_DEFAULT_SONNET_MODEL\": \"auto\",",
                "    \"ANTHROPIC_DEFAULT_OPUS_MODEL\": \"strong\"",
                "  }",
                "}",
            ]),
            notes: format!(
                "{via_toggle} 同时移除会与网关令牌冲突的 ANTHROPIC_API_KEY / apiKeyHelper，以及会绕过网关的顶层 apiKey / apiBaseUrl。若只配置了 OpenAI Responses 上游，网关会把 Messages 请求翻译过去再翻回 Anthropic 格式；签名思考与 count_tokens 这类 Anthropic 专有能力不可用。接入后需重启 Claude Code 会话。"
            ),
            rollback: rollback.clone(),
        },
        ClientSnippet {
            id: "codex-cli".to_string(),
            title: "Codex CLI".to_string(),
            protocol: Protocol::Responses,
            protocol_label: "Responses".to_string(),
            base_url: base_v1.clone(),
            recommended_models: models.clone(),
            config_snippet: codex_snippet.clone(),
            notes: format!(
                "{via_toggle} {codex_shared} 保留注释与其它 provider，不改 auth.json 登录态。需较新版本的 Codex。"
            ),
            rollback: rollback.clone(),
        },
        ClientSnippet {
            id: "antigravity".to_string(),
            title: "Antigravity".to_string(),
            protocol: Protocol::Responses,
            protocol_label: "Chat Completions".to_string(),
            base_url: base.clone(),
            recommended_models: models.clone(),
            config_snippet: snippet(&[
                "// ~/.antigravity/settings.json（合并，勿整体覆盖）",
                "{",
                "  \"models\": {",
                "    \"defaultModelId\": \"auto\",",
                &format!("    \"listSource\": \"{base_v1}/models?format=antigravity\","),
                "  },",
                "  \"gateway\": {",
                "    \"enabled\": true,",
                &format!("    \"url\": \"{base}\","),
                "    \"wireProtocol\": \"openai\",",
                &format!("    \"apiKey\": \"{token_placeholder}\""),
                "  }",
                "}",
            ]),
            notes: format!(
                "{via_toggle} 走 /v1/chat/completions 入口，模型列表由网关提供（auto / fast / strong）。接入后需重启 Antigravity。"
            ),
            rollback: rollback.clone(),
        },
        ClientSnippet {
            id: "opencode".to_string(),
            title: "OpenCode".to_string(),
            protocol: Protocol::Responses,
            protocol_label: "Chat Completions".to_string(),
            base_url: base_v1.clone(),
            recommended_models: models.clone(),
            config_snippet: snippet(&[
                "// ~/.config/opencode/opencode.json（合并，勿整体覆盖）",
                "{",
                "  \"provider\": {",
                "    \"model-router\": {",
                "      \"npm\": \"@ai-sdk/openai-compatible\",",
                "      \"name\": \"Model Router\",",
                "      \"options\": {",
                &format!("        \"baseURL\": \"{base_v1}\","),
                &format!("        \"apiKey\": \"{token_placeholder}\""),
                "      },",
                &opencode_models,
                "    }",
                "  },",
                "  \"model\": \"model-router/auto\"",
                "}",
            ]),
            notes: format!(
                "{via_toggle} 走 /v1/chat/completions 入口；其它 provider 与设置原样保留。"
            ),
            rollback: rollback.clone(),
        },
        ClientSnippet {
            id: "codex-desktop".to_string(),
            title: "Codex Windows 桌面版".to_string(),
            protocol: Protocol::Responses,
            protocol_label: "Responses".to_string(),
            base_url: base_v1.clone(),
            recommended_models: models.clone(),
            config_snippet: codex_snippet,
            notes: format!("{via_toggle} {codex_shared} 不改 auth.json 登录态。"),
            rollback: rollback.clone(),
        },
        ClientSnippet {
            id: "claude-desktop".to_string(),
            title: "Claude Desktop (3P 网关模式)".to_string(),
            protocol: Protocol::Messages,
            protocol_label: "Messages".to_string(),
            base_url: base.clone(),
            recommended_models: models.clone(),
            config_snippet: snippet(&[
                "// Windows Claude Desktop 3P → RosterCast",
                "{",
                "  \"inferenceProvider\": \"gateway\",",
                &format!("  \"inferenceGatewayBaseUrl\": \"{base}\","),
                "  \"inferenceGatewayAuthScheme\": \"bearer\",",
                "  \"inferenceModels\": [",
                "    {\"name\": \"rostercast-auto/claude-sonnet-4-6\", \"labelOverride\": \"RosterCast 自动分流 (auto)\", \"behavesAs\": \"claude-sonnet-4-6\"},",
                "    {\"name\": \"rostercast-fast/claude-haiku-4-5\", \"labelOverride\": \"RosterCast 轻量档 (fast)\", \"behavesAs\": \"claude-haiku-4-5\"},",
                "    {\"name\": \"rostercast-strong/claude-opus-4-6\", \"labelOverride\": \"RosterCast 旗舰档 (strong)\", \"behavesAs\": \"claude-opus-4-6\"}",
                "  ]",
                "}",
            ]),
            notes: "仅适用于已启用第三方推理（3P）模式的 Windows Claude Desktop。打开开关会备份配置库索引、新建并选用 Model Router 配置，不修改原有配置或官方登录。请先完全退出 Claude Desktop，接入后重新打开。".to_string(),
            rollback: "关闭开关会移除 Model Router 的 3P 配置；若它仍是选中的配置，则切回原来的配置。断开后请重启 Claude Desktop。".to_string(),
        },
        ClientSnippet {
            id: "gemini-cli".to_string(),
            title: "Gemini CLI".to_string(),
            protocol: Protocol::Responses,
            protocol_label: "Chat Completions".to_string(),
            base_url: base_v1.clone(),
            recommended_models: Vec::new(),
            config_snippet: "暂不支持开关接入：Gemini CLI 的自定义 OpenAI 兼容端点需要单独验证，目前只做安装检测。".to_string(),
            notes: "网关已提供 /v1/chat/completions 入口；此客户端的配置写入尚未验证，故不提供开关。".to_string(),
            rollback: "无需回滚（本工具不会改动 Gemini CLI 配置）。".to_string(),
        },
        ClientSnippet {
            id: "deepseek-harness".to_string(),
            title: "DeepSeek Harness".to_string(),
            protocol: Protocol::Responses,
            protocol_label: "Responses".to_string(),
            base_url: base_v1.clone(),
            recommended_models: models.clone(),
            config_snippet: snippet(&[
                "协议类型: OpenAI Responses",
                &format!("Base URL: {base_v1}"),
                &format!("API Token: {token_placeholder}"),
                "模型名称: auto（若自动发现不可用请手工输入 auto）",
            ]),
            notes: "暂不支持开关接入：Harness 的 YAML 配置写入尚未验证，目前只做安装检测。".to_string(),
            rollback: "在「自定义模型 API」中切回内置或原有提供商配置。".to_string(),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_server::{build_mock_secrets, MockServerManager};
    use crate::storage::default_starter_config;
    use std::sync::{Arc, RwLock};

    use crate::keyring_store::DesktopSecretProvider;
    use crate::storage::AppSettings;
    use router_core::controller::GatewayController;

    fn test_route_group(
        id: &str,
        provider: &str,
        model_id: &str,
        enabled: bool,
    ) -> router_core::config::RouteGroup {
        let member = router_core::config::RouteMember {
            provider: provider.to_string(),
            id: model_id.to_string(),
        };
        router_core::config::RouteGroup {
            hard_rules: Vec::new(),
            roles: Vec::new(),
            id: id.to_string(),
            name: format!("组 {id}"),
            description: String::new(),
            enabled,
            members: vec![member.clone()],
            default_member: member,
            default_fallbacks: Vec::new(),
            allow_member_fallback: false,
            on_no_match: router_core::config::RouteNoMatch::Default,
            classifier: None,
        }
    }

    #[test]
    fn route_target_validation_rejects_missing_disabled_and_incompatible_groups() {
        let mut cfg = default_starter_config();
        cfg.route_groups = vec![
            test_route_group("responses", "openai-responses", "gpt-5", true),
            test_route_group("messages", "anthropic-messages", "claude-haiku-4-5", true),
            test_route_group("off", "openai-responses", "gpt-5", false),
        ];
        assert!(
            resolve_target_model(&cfg, "codex-cli", Some("route/missing"))
                .unwrap_err()
                .contains("不存在")
        );
        assert!(resolve_target_model(&cfg, "codex-cli", Some("route/off"))
            .unwrap_err()
            .contains("已停用"));
        let err = resolve_target_model(&cfg, "codex-cli", Some("route/messages")).unwrap_err();
        assert!(err.contains("Responses"), "{err}");
        assert_eq!(
            resolve_target_model(&cfg, "codex-cli", Some("route/responses"))
                .unwrap()
                .0,
            "route/responses"
        );
        assert_eq!(
            resolve_target_model(&cfg, "claude-code", None).unwrap().0,
            "auto"
        );
        assert_eq!(
            resolve_target_model(&cfg, "claude-code", Some("auto"))
                .unwrap()
                .0,
            "auto"
        );
    }

    #[test]
    fn enabled_route_groups_enable_messages_client_without_two_tiers_and_feed_snippets() {
        let mut cfg = default_starter_config();
        cfg.server.responses = false;
        cfg.server.messages = true;
        cfg.models.retain(|model| {
            model.provider == "anthropic-messages" && model.id == "claude-haiku-4-5"
        });
        cfg.route_groups = vec![test_route_group(
            "team",
            "anthropic-messages",
            "claude-haiku-4-5",
            true,
        )];

        let detections = detect_local_clients_sync(&cfg, "127.0.0.1:8787", None);
        let claude = detections
            .iter()
            .find(|item| item.id == "claude-code")
            .unwrap();
        assert!(claude.endpoint_ready);
        assert!(!claude.tiers_ready);
        let snippets = render_client_snippets(&cfg, "127.0.0.1:8787", false);
        assert!(snippets
            .iter()
            .find(|snippet| snippet.id == "deepseek-harness")
            .unwrap()
            .recommended_models
            .contains(&"route/team".to_string()));
        assert!(snippets
            .iter()
            .find(|snippet| snippet.id == "opencode")
            .unwrap()
            .config_snippet
            .contains("route/team"));
    }

    #[test]
    fn client_address_falls_back_to_config_when_gateway_is_stopped() {
        let cfg = default_starter_config();
        let expected = cfg.server.listen.clone();
        assert_eq!(client_listen_addr(&cfg, None), expected);
        assert_eq!(client_listen_addr(&cfg, Some("")), expected);
        assert_eq!(
            client_listen_addr(&cfg, Some("127.0.0.1:18787")),
            "127.0.0.1:18787"
        );
        assert!(!client_listen_addr(&cfg, None).is_empty());
    }

    #[test]
    fn client_snippets_never_include_demo_or_plaintext_tokens() {
        let cfg = default_starter_config();
        let snippets = render_client_snippets(&cfg, "127.0.0.1:8787", true);
        let text = serde_json::to_string(&snippets).unwrap();
        assert!(!text.contains("demo-local-token"));
        assert!(text.contains("<网关令牌"));
    }

    #[test]
    fn messages_clients_are_ready_when_only_responses_models_exist() {
        // 用户常见的 magpie 配置：只有 Responses 上游，但开启 /v1/messages。
        // 网关会把 Messages 请求翻译到 Responses，所以 Claude Code 的开关应当可用。
        let mut cfg = default_starter_config();
        cfg.providers.retain(|p| p.protocol == Protocol::Responses);
        cfg.models.retain(|m| m.provider == "openai-responses");

        let items = detect_local_clients_sync(&cfg, "127.0.0.1:8787", None);
        let claude = items
            .iter()
            .find(|i| i.id == "claude-code")
            .expect("claude-code row");
        assert!(claude.endpoint_ready, "bridge makes /v1/messages usable");
        assert!(claude.tiers_ready);

        // 关掉 /v1/messages 后入口就不存在了，开关必须禁用。
        cfg.server.messages = false;
        let items = detect_local_clients_sync(&cfg, "127.0.0.1:8787", None);
        let claude = items.iter().find(|i| i.id == "claude-code").unwrap();
        assert!(!claude.endpoint_ready);
    }

    /// 缓存键只在配置、监听地址、令牌指纹三者都未变时才命中；
    /// 任何一项变化（例如改了供应商、换了令牌）都必须重新探测。
    #[test]
    fn client_detection_cache_key_tracks_config_addr_and_token() {
        let base = ClientDetectionCacheKey {
            cfg: default_starter_config(),
            addr: "127.0.0.1:8787".to_string(),
            token_fingerprint: Some("fp".to_string()),
        };
        assert!(base.clone() == base);

        let mut other_addr = base.clone();
        other_addr.addr = "127.0.0.1:9999".to_string();
        assert!(base != other_addr);

        let mut other_token = base.clone();
        other_token.token_fingerprint = None;
        assert!(base != other_token);

        let mut other_cfg = base.clone();
        other_cfg.cfg.server.messages = !other_cfg.cfg.server.messages;
        assert!(base != other_cfg);

        let cache = ClientDetectionCache {
            at: Instant::now(),
            key: base.clone(),
            detections: Vec::new(),
        };
        assert!(cache.at.elapsed() < CLIENT_DETECTION_TTL);
    }

    #[tokio::test]
    async fn import_context_rejects_mock_demo_mode() {
        let mock_server = Arc::new(MockServerManager::default());
        mock_server.ensure_started().await.unwrap();
        let secrets = Arc::new(DesktopSecretProvider::new());
        secrets.set_mock_overrides(Some(build_mock_secrets()));
        let controller = Arc::new(GatewayController::new(default_starter_config()));
        let state = DesktopState {
            controller,
            secrets,
            mock_server: mock_server.clone(),
            settings: RwLock::new(AppSettings::default()),
            config_load_warning: RwLock::new(None),
            config_corrupt_backup: RwLock::new(None),
            client_detection_cache: RwLock::new(None),
        };
        let err = import_context(&state).await.unwrap_err();
        assert!(err.contains("演示模式"), "{err}");
        mock_server.stop().await;
    }
}
