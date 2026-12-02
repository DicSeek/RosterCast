use std::process::Command;

use serde::{Deserialize, Serialize};
use tauri::State;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

use crate::storage::{app_data_dir, save_settings, AppSettings};

use super::DesktopState;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticExportResult {
    pub saved_path: String,
    pub report_json: String,
    pub sentinel_leaks_found: usize,
}

#[tauri::command]
pub async fn get_app_settings(state: State<'_, DesktopState>) -> Result<AppSettings, String> {
    Ok(state.settings.read().expect("settings lock").clone())
}

#[tauri::command]
pub async fn save_app_settings(
    state: State<'_, DesktopState>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    save_settings(&settings)?;
    *state.settings.write().expect("settings lock") = settings.clone();
    Ok(settings)
}

#[tauri::command]
pub async fn open_config_dir() -> Result<(), String> {
    let dir = app_data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建配置目录: {e}"))?;
    #[cfg(target_os = "windows")]
    {
        Command::new("explorer.exe")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("无法打开配置目录: {e}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("无法打开配置目录: {e}"))?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("无法打开配置目录: {e}"))?;
    }
    Ok(())
}

/// 诊断包附带的日志行数。
const LOG_TAIL_LINES: usize = 200;

/// 读取 `<app data>/logs` 下最新一个日志文件的末尾若干行。
///
/// 只返回日志文本，由调用方统一过一遍哨兵泄漏校验；读取失败时返回说明而不是
/// 让整个导出失败。
fn recent_log_tail(max_lines: usize) -> Vec<String> {
    let dir = crate::storage::log_dir();
    let newest = match std::fs::read_dir(&dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .filter(|e| {
                e.path()
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| ext.eq_ignore_ascii_case("log"))
                    .unwrap_or(false)
            })
            .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok()),
        Err(_) => None,
    };
    let Some(entry) = newest else {
        return vec!["（没有找到日志文件）".to_string()];
    };
    let path = entry.path();
    let content = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(err) => return vec![format!("（读取 {} 失败: {err}）", path.display())],
    };
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    if lines.len() > max_lines {
        lines.drain(..lines.len() - max_lines);
    }
    lines
}

#[tauri::command]
pub async fn export_diagnostic_report(
    state: State<'_, DesktopState>,
) -> Result<DiagnosticExportResult, String> {
    let cfg = state.controller.config_snapshot();
    let status = state.controller.status().await;
    let metrics = state.controller.telemetry().summary();
    let ledger_7d = state.controller.telemetry().ledger().snapshot(7, 0);
    let bandit_stats = state.controller.telemetry().bandit().stats();
    let recent = state.controller.telemetry().recent();
    let secret_statuses = state.secrets.list_statuses_for_config(&cfg);
    let sentinels = state.secrets.collect_active_sentinels(&cfg);

    let report = serde_json::json!({
        "app_version": env!("CARGO_PKG_VERSION"),
        "gateway_status": status,
        "metrics_summary": metrics,
        "savings_ledger_7d": ledger_7d,
        "bandit_stats": bandit_stats,
        "secret_statuses": secret_statuses,
        "sanitized_config": diagnostic_config(&cfg),
        "recent_telemetry_count": recent.len(),
        "recent_telemetry": recent,
        "log_tail": recent_log_tail(LOG_TAIL_LINES),
    });

    let report_json =
        serde_json::to_string_pretty(&report).map_err(|e| format!("序列化诊断报告失败: {e}"))?;

    let mut leaks = 0usize;
    for s in &sentinels {
        if !s.is_empty() && report_json.contains(s) {
            leaks += 1;
        }
    }
    if leaks > 0 {
        return Err("诊断报告脱敏校验未通过：检测到潜在密钥内容，已中止导出".to_string());
    }

    let dir = app_data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建导出目录: {e}"))?;
    let out_path = dir.join("diagnostic-report.json");
    std::fs::write(&out_path, &report_json).map_err(|e| format!("写入诊断报告失败: {e}"))?;

    Ok(DiagnosticExportResult {
        saved_path: out_path.display().to_string(),
        report_json,
        sentinel_leaks_found: leaks,
    })
}

fn diagnostic_config(config: &router_core::config::Config) -> serde_json::Value {
    let mut value = serde_json::to_value(config).expect("config serializes");
    // Draft prose is deliberately not a diagnostic artifact. Exclude the entire
    // generated rule content too: a malicious upstream could echo prose into a
    // keyword, rule name or responsibility even though we never store raw output.
    if let Some(groups) = value.get_mut("route_groups") {
        *groups = serde_json::json!({"count": config.route_groups.len(), "content": "omitted_for_privacy"});
    }
    value
}

fn hidden_command(bin: &str) -> Command {
    #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
    let mut cmd = Command::new(bin);
    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[derive(Debug, Clone)]
pub(crate) struct CliProbe {
    pub(crate) detail: String,
}

/// 在 PATH（`where.exe`，能发现 npm 安装的 `.cmd`/`.bat` 包装器）与常见安装目录中定位 CLI。
fn locate_cli(name: &str, extra_candidates: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Ok(output) = hidden_command("where.exe").arg(name).output() {
            if output.status.success() {
                // `where.exe` 写出的是系统 OEM 代码页（简体中文为 GBK），按 UTF-8 解码会把
                // 中文用户名变成替换字符，导致已安装的 CLI 被误判为不存在。
                for line in crate::win_paths::decode_console_output(&output.stdout).lines() {
                    let p = std::path::PathBuf::from(line.trim());
                    if !line.trim().is_empty() && p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(output) = hidden_command("which").arg(name).output() {
            if output.status.success() {
                let line = String::from_utf8_lossy(&output.stdout).trim().to_string();
                let p = std::path::PathBuf::from(&line);
                if !line.is_empty() && p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    extra_candidates.iter().find(|p| p.is_file()).cloned()
}

/// 检测只定位文件，绝不执行 PATH 中找到的程序；`.cmd`/`.bat` 尤其可能
/// 来自用户可写目录，打开检测页不能成为代码执行入口。
pub(crate) fn detect_cli(name: &str, extra_candidates: &[std::path::PathBuf]) -> Option<CliProbe> {
    let path = locate_cli(name, extra_candidates)?;
    Some(CliProbe {
        detail: format!("已安装：{}", path.display()),
    })
}

pub(crate) fn check_windows_appx(name_part: &str) -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        let script = format!(
            "Get-AppxPackage -Name '*{name_part}*' | Select-Object -First 1 -ExpandProperty Version"
        );
        let output = hidden_command("powershell")
            .args(["-NoProfile", "-Command", &script])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let ver = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if ver.is_empty() {
            None
        } else {
            Some(format!("Windows 应用版本 {ver}"))
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = name_part;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_config_omits_entire_route_group_content() {
        use router_core::config::RouteGroup;
        let mut cfg = crate::storage::default_starter_config();
        let member = serde_json::json!({"provider":cfg.models[0].provider,"id":cfg.models[0].id});
        let other = serde_json::json!({"provider":cfg.models[1].provider,"id":cfg.models[1].id});
        let marker = "PRIVATE_HYBRID_DIAGNOSTIC_SENTINEL";
        let mut group: RouteGroup = serde_json::from_value(serde_json::json!({
            "id":"work","name":marker,"description":marker,"enabled":true,
            "members":[member,other],"default_member":member,
            "on_no_match":"default"
        }))
        .unwrap();
        group.hard_rules = serde_json::from_value(serde_json::json!([{
            "id":"private","name":marker,"match_mode":"any",
            "conditions":[{"type":"keywords","keywords":[marker]}],"target":member
        }]))
        .unwrap();
        group.roles = serde_json::from_value(serde_json::json!([{
            "id":"role","name":marker,"description":marker,"target":member,
            "evidence":{"deliverables":[marker],"actions":[marker]},
            "positive_examples":[marker],"negative_examples":[marker]
        }]))
        .unwrap();
        cfg.route_groups.push(group);
        assert!(serde_json::to_string(&cfg).unwrap().contains(marker));
        let diagnostic = diagnostic_config(&cfg);
        assert_eq!(diagnostic["route_groups"]["count"], cfg.route_groups.len());
        assert_eq!(diagnostic["route_groups"]["content"], "omitted_for_privacy");
        assert!(!diagnostic.to_string().contains(marker));
        for field in ["positive_examples", "negative_examples", "hard_rules"] {
            assert!(!diagnostic.to_string().contains(field));
        }
    }

    #[cfg(windows)]
    #[test]
    fn detection_does_not_execute_path_programs() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis();
        let dir =
            std::env::temp_dir().join(format!("mr_readonly_probe_{}_{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("executed.txt");
        let candidate = dir.join("mr-readonly-probe.cmd");
        std::fs::write(
            &candidate,
            format!("@echo off\r\necho executed> \"{}\"\r\n", marker.display()),
        )
        .unwrap();
        let found = detect_cli("mr-readonly-probe", &[candidate]);
        assert!(found.is_some());
        assert!(!marker.exists(), "detection executed a PATH program");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
