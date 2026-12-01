//! 本机 Agent 客户端检测与一键接入。
//!
//! 接入中心是「一行一个客户端 + 开关」：
//! - 检测阶段完全只读：PATH（`where.exe`，可发现 npm 安装的 `.cmd` 包装器）、
//!   常见安装目录、配置目录与 Windows Appx 包。
//! - 打开开关立即写入：先把原配置文件带时间戳备份到应用数据目录，再以「合并而非
//!   覆盖」的方式写入指向本网关的配置（保留用户其它设置）。
//! - 关闭开关即断开：恢复接入前的备份；找不到备份时只移除本网关写入的键。
//!
//! 各客户端的配置格式在 `client_claude` / `client_codex` / `client_antigravity` /
//! `client_opencode` 中，本模块只负责备份、原子写入与接入/断开的流程。
//!
//! 网关令牌只从凭据库/环境变量流向客户端配置文件，绝不经前端回显明文。

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use router_core::affinity::sha256_hex;
use router_core::secrets::mask_secret;

use crate::client_antigravity::Antigravity;
use crate::client_claude::ClaudeCode;
use crate::client_codex::CodexCli;
use crate::client_opencode::OpenCode;

/// 同一进程内的接入/断开必须串行执行；UI 忙碌标记不能替代后端事务锁。
static IMPORT_LOCK: Mutex<()> = Mutex::new(());
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) fn import_lock() -> std::sync::MutexGuard<'static, ()> {
    IMPORT_LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

fn next_temp_id() -> u64 {
    TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
}

/// 网关监听地址与令牌，按客户端习惯拼成两种 Base URL。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteGroupModel {
    pub id: String,
    pub name: String,
}

impl RouteGroupModel {
    pub fn external_model(&self) -> String {
        format!("route/{}", self.id)
    }
}

#[derive(Debug, Clone)]
pub struct Endpoints {
    /// `host:port`
    pub addr: String,
    pub token: String,
    /// `auto` or a validated `route/<id>` selected in the client page.
    pub target_model: String,
    /// Enabled route groups exposed to clients that have a model catalog.
    pub route_groups: Vec<RouteGroupModel>,
}

impl Endpoints {
    pub fn new(addr: &str, token: &str) -> Self {
        Self::with_target(addr, token, "auto", Vec::new())
    }

    pub fn with_target(
        addr: &str,
        token: &str,
        target_model: &str,
        route_groups: Vec<RouteGroupModel>,
    ) -> Self {
        Self {
            addr: addr.to_string(),
            token: token.to_string(),
            target_model: target_model.to_string(),
            route_groups,
        }
    }

    /// `http://<addr>`（Anthropic Messages、Antigravity 用）。
    pub fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// `http://<addr>/v1`（OpenAI 兼容客户端用）。
    pub fn base_v1(&self) -> String {
        format!("http://{}/v1", self.addr)
    }
}

/// 某个客户端配置当前指向哪里。
#[derive(Debug, Clone, Default)]
pub struct ClientStatus {
    /// 配置已指向本网关（开关应显示为打开）。
    pub imported: bool,
    /// 配置里现有的 Base URL；`None` 表示客户端没有配置任何自定义地址。
    pub points_to: Option<String>,
    /// 客户端当前选用模型/别名（仅用于展示）。
    pub model: Option<String>,
}

/// 两个 Base URL 是否指向同一地址（忽略末尾斜杠）。
pub(crate) fn same_url(a: &str, b: &str) -> bool {
    a.trim().trim_end_matches('/') == b.trim().trim_end_matches('/')
}

/// 去掉 UTF-8 BOM（编辑器与 PowerShell 的 Out-File 常会写入）。
pub(crate) fn strip_bom(raw: &str) -> &str {
    raw.strip_prefix('\u{feff}').unwrap_or(raw)
}

/// 支持一键接入的客户端类型（必须有可写的本地配置文件，且协议与本网关匹配）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportClient {
    ClaudeCode,
    CodexCli,
    Antigravity,
    OpenCode,
}

/// 一种客户端配置文件的读写方式。
pub(crate) trait ClientConfig: Sized {
    const ID: &'static str;
    const NAME: &'static str;
    /// 入口协议的展示名，如 `Messages`、`Responses`、`Chat Completions`。
    const PROTOCOL_LABEL: &'static str;

    /// 客户端主配置文件路径（相对用户主目录）。
    fn config_path(home: &Path) -> PathBuf;

    /// 解析配置并判断它指向哪里。
    fn status_from_raw(raw: Option<&str>, ep: &Endpoints) -> ClientStatus;

    /// 生成接入本网关后的完整文件内容，以及人类可读的变更清单（令牌只显示掩码）。
    fn render(
        raw: Option<&str>,
        ep: &Endpoints,
        masked: &str,
    ) -> Result<(String, Vec<String>), String>;

    /// 没有备份时的断开方式：只移除/停用本网关写入的键，其余设置原样保留。
    fn strip(raw: &str, ep: &Endpoints) -> Result<String, String>;

    /// 读取配置文件原文；文件不存在返回 `None`。
    fn read_raw(home: &Path) -> Result<Option<String>, String> {
        let path = Self::config_path(home);
        if !path.exists() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("读取现有配置失败 ({}): {e}", path.display()))?;
        Ok(Some(strip_bom(&raw).to_string()))
    }

    fn status(home: &Path, ep: &Endpoints) -> ClientStatus {
        let raw = Self::read_raw(home).ok().flatten();
        Self::status_from_raw(raw.as_deref(), ep)
    }
}

macro_rules! for_each_client {
    ($client:expr, $ty:ident => $body:expr) => {
        match $client {
            ImportClient::ClaudeCode => {
                type $ty = ClaudeCode;
                $body
            }
            ImportClient::CodexCli => {
                type $ty = CodexCli;
                $body
            }
            ImportClient::Antigravity => {
                type $ty = Antigravity;
                $body
            }
            ImportClient::OpenCode => {
                type $ty = OpenCode;
                $body
            }
        }
    };
}

impl ImportClient {
    pub const ALL: [ImportClient; 4] = [
        ImportClient::ClaudeCode,
        ImportClient::CodexCli,
        ImportClient::Antigravity,
        ImportClient::OpenCode,
    ];

    pub fn parse(id: &str) -> Option<Self> {
        // Desktop and CLI share both the config and the existing backup transaction.
        if id == "codex-desktop" {
            return Some(Self::CodexCli);
        }
        Self::ALL.into_iter().find(|c| c.id() == id)
    }

    pub fn id(self) -> &'static str {
        for_each_client!(self, C => C::ID)
    }

    pub fn display_name(self) -> &'static str {
        for_each_client!(self, C => C::NAME)
    }

    pub fn protocol_label(self) -> &'static str {
        for_each_client!(self, C => C::PROTOCOL_LABEL)
    }

    /// 客户端主配置文件路径。
    pub fn config_path(self, home: &Path) -> PathBuf {
        for_each_client!(self, C => C::config_path(home))
    }

    fn read_raw(self, home: &Path) -> Result<Option<String>, String> {
        for_each_client!(self, C => C::read_raw(home))
    }

    fn status_from_raw(self, raw: Option<&str>, ep: &Endpoints) -> ClientStatus {
        for_each_client!(self, C => C::status_from_raw(raw, ep))
    }
}

pub fn is_imported(client: ImportClient, home: &Path, listen_addr: &str) -> bool {
    let ep = Endpoints::new(listen_addr, "");
    for_each_client!(client, C => C::status(home, &ep)).imported
}

/// 客户端配置当前指向哪里（只读）。
pub fn client_status(client: ImportClient, home: &Path, listen_addr: &str) -> ClientStatus {
    let ep = Endpoints::new(listen_addr, "");
    let mut status = for_each_client!(client, C => C::status(home, &ep));
    status.points_to = status.points_to.map(|url| sanitize_display_url(&url));
    status
}

/// 读取一次客户端的完整检测状态。元数据存在时，以接入时实际写入的地址为准，
/// 这样网关停止或 `127.0.0.1:0` 重新分配端口后仍能识别并断开。
pub fn inspect_client(
    client: ImportClient,
    home: &Path,
    backup_root: &Path,
    current_addr: &str,
    current_token_fingerprint: Option<&str>,
) -> ClientInspection {
    let config_path = client.config_path(home);
    let raw = client.read_raw(home).ok().flatten();
    let metadata = read_metadata(backup_root, client)
        .filter(|meta| Path::new(&meta.config_path) == config_path.as_path());
    if let Some(meta) = metadata {
        let ep = Endpoints::new(&meta.endpoint, "");
        let mut status = client.status_from_raw(raw.as_deref(), &ep);
        status.points_to = status.points_to.map(|url| sanitize_display_url(&url));
        return ClientInspection {
            status,
            managed: true,
            has_backup: metadata_backup_path(backup_root, client, &meta).is_file(),
            auth_current: current_token_fingerprint
                .map(|fingerprint| fingerprint == meta.token_fingerprint)
                .unwrap_or(false),
        };
    }

    let ep = Endpoints::new(current_addr, "");
    let mut status = client.status_from_raw(raw.as_deref(), &ep);
    status.points_to = status.points_to.map(|url| sanitize_display_url(&url));
    ClientInspection {
        status,
        managed: false,
        has_backup: false,
        auth_current: true,
    }
}

/// 检测结果会进入前端，因此必须去掉 URL 中可能携带的 userinfo、查询和片段。
pub(crate) fn sanitize_display_url(raw: &str) -> String {
    let raw = raw.trim();
    let Some((scheme, rest)) = raw.split_once("://") else {
        return raw.to_string();
    };
    let without_fragment = rest.split('#').next().unwrap_or(rest);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    let (authority, path) = without_query
        .split_once('/')
        .map(|(authority, path)| (authority, format!("/{path}")))
        .unwrap_or_else(|| (without_query, String::new()));
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    format!("{scheme}://{authority}{path}")
}

/// 检测时使用的完整状态：当前配置、是否仍由本网关管理、备份与令牌是否有效。
#[derive(Debug, Clone)]
pub struct ClientInspection {
    pub status: ClientStatus,
    pub managed: bool,
    pub has_backup: bool,
    pub auth_current: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportOutcome {
    pub client_id: String,
    pub config_path: String,
    pub backup_path: Option<String>,
    /// 本次是否新建了备份（包括“接入前文件不存在”的标记）。
    pub backup_created: bool,
    /// 首次接入前配置文件是否存在。
    pub config_was_absent: bool,
    pub changes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RollbackOutcome {
    pub client_id: String,
    pub config_path: String,
    /// 恢复所用的备份；`None` 表示没有备份，只移除了本网关写入的键。
    pub restored_from: Option<String>,
}

// ---------------------------------------------------------------------------
// 备份与原子写入
// ---------------------------------------------------------------------------

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 接入前「配置文件不存在」时写入的空备份的扩展名：断开时删除该文件。
const ABSENT_SUFFIX: &str = ".absent.bak";

#[derive(Debug, Clone)]
struct Backup {
    path: PathBuf,
    file_was_absent: bool,
}

fn backup_dir_for(backup_root: &Path, client: ImportClient) -> PathBuf {
    backup_root.join(client.id())
}

/// 列出某客户端的全部备份（按时间戳升序）。
#[cfg(test)]
fn list_backups(backup_root: &Path, client: ImportClient) -> Vec<Backup> {
    let dir = backup_dir_for(backup_root, client);
    let mut out: Vec<Backup> = fs::read_dir(&dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter_map(|p| {
                    let name = p.file_name().and_then(|n| n.to_str())?;
                    if !p.is_file() {
                        return None;
                    }
                    if name.ends_with(ABSENT_SUFFIX) {
                        Some(Backup {
                            path: p,
                            file_was_absent: true,
                        })
                    } else if name.ends_with(".bak") {
                        Some(Backup {
                            path: p,
                            file_was_absent: false,
                        })
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

const METADATA_FILE: &str = "active.json";

/// 当前接入事务的凭据。它不含令牌明文，只保存 SHA-256 指纹用于检测轮换。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ImportMetadata {
    version: u32,
    client_id: String,
    config_path: String,
    backup_file_name: String,
    file_was_absent: bool,
    endpoint: String,
    token_fingerprint: String,
}

fn metadata_path(backup_root: &Path, client: ImportClient) -> PathBuf {
    backup_dir_for(backup_root, client).join(METADATA_FILE)
}

fn valid_backup_name(name: &str, file_was_absent: bool) -> bool {
    let path = Path::new(name);
    let is_plain_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == name);
    is_plain_name
        && if file_was_absent {
            name.ends_with(ABSENT_SUFFIX)
        } else {
            name.ends_with(".bak") && !name.ends_with(ABSENT_SUFFIX)
        }
}

fn read_metadata(backup_root: &Path, client: ImportClient) -> Option<ImportMetadata> {
    let raw = fs::read_to_string(metadata_path(backup_root, client)).ok()?;
    let meta: ImportMetadata = serde_json::from_str(&raw).ok()?;
    if meta.version != 1
        || meta.client_id != client.id()
        || meta.endpoint.trim().is_empty()
        || meta.token_fingerprint.len() != 64
        || !meta
            .token_fingerprint
            .bytes()
            .all(|b| b.is_ascii_hexdigit())
        || !valid_backup_name(&meta.backup_file_name, meta.file_was_absent)
    {
        return None;
    }
    Some(meta)
}

fn metadata_backup_path(
    backup_root: &Path,
    client: ImportClient,
    meta: &ImportMetadata,
) -> PathBuf {
    backup_dir_for(backup_root, client).join(&meta.backup_file_name)
}

pub fn has_backup(backup_root: &Path, client: ImportClient) -> bool {
    read_metadata(backup_root, client)
        .map(|meta| metadata_backup_path(backup_root, client, &meta).is_file())
        .unwrap_or(false)
}

struct TempFileGuard {
    path: PathBuf,
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub(crate) fn atomic_write(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建目录失败 ({}): {e}", parent.display()))?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let tmp = path.with_file_name(format!(
        ".{file_name}.{}.{}.model-router.tmp",
        std::process::id(),
        next_temp_id()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&tmp)
        .map_err(|e| format!("创建临时文件失败 ({}): {e}", tmp.display()))?;
    let guard = TempFileGuard { path: tmp.clone() };
    file.write_all(content)
        .map_err(|e| format!("写入临时文件失败 ({}): {e}", tmp.display()))?;
    file.sync_all()
        .map_err(|e| format!("同步临时文件失败 ({}): {e}", tmp.display()))?;
    drop(file);
    fs::rename(&tmp, path).map_err(|e| format!("写入配置失败 ({}): {e}", path.display()))?;
    // After a successful rename the guard removes a path that no longer exists.
    let _ = guard;
    Ok(())
}

/// 备份现有配置文件；文件不存在时留一个空标记，断开时据此删除配置文件。
fn backup_existing(
    config_path: &Path,
    backup_root: &Path,
    client: ImportClient,
) -> Result<Backup, String> {
    let dir = backup_dir_for(backup_root, client);
    fs::create_dir_all(&dir).map_err(|e| format!("创建备份目录失败 ({}): {e}", dir.display()))?;
    let unique = format!("{}.{}", now_millis(), next_temp_id());
    let (name, file_was_absent) = if config_path.exists() {
        (format!("{unique}.bak"), false)
    } else {
        (format!("{unique}{ABSENT_SUFFIX}"), true)
    };
    let backup_path = dir.join(name);
    if file_was_absent {
        fs::write(&backup_path, b"")
            .map_err(|e| format!("创建备份标记失败 ({}): {e}", backup_path.display()))?;
    } else {
        fs::copy(config_path, &backup_path).map_err(|e| {
            format!(
                "备份原配置失败 ({} -> {}): {e}",
                config_path.display(),
                backup_path.display()
            )
        })?;
    }
    Ok(Backup {
        path: backup_path,
        file_was_absent,
    })
}

// ---------------------------------------------------------------------------
// 对外入口：接入 / 断开
// ---------------------------------------------------------------------------

/// 打开开关：备份原文件 → 写入元数据 → 合并写入。失败时不改动原文件。
pub fn apply(
    client: ImportClient,
    home: &Path,
    backup_root: &Path,
    ep: &Endpoints,
) -> Result<ImportOutcome, String> {
    let _transaction = import_lock();
    let masked = mask_secret(&ep.token);
    let config_path = client.config_path(home);

    // 先在内存中完成合并与序列化，任何解析错误都不会触碰磁盘上的原文件。
    let raw = client.read_raw(home)?;
    let (content, changes) = for_each_client!(client, C => C::render(raw.as_deref(), ep, &masked))?;

    let prior = read_metadata(backup_root, client)
        .filter(|meta| Path::new(&meta.config_path) == config_path.as_path());
    // 只有当前配置仍指向该元数据记录的地址时，原备份才属于“当前这次接入”。
    // 用户手动改到其它 provider 后再次接入，必须重新备份当前内容。
    let reusable = prior.as_ref().is_some_and(|meta| {
        let old_ep = Endpoints::new(&meta.endpoint, "");
        client.status_from_raw(raw.as_deref(), &old_ep).imported
    });
    let (backup, backup_created, config_was_absent) = if reusable {
        let meta = prior.as_ref().expect("reusable metadata");
        (
            Backup {
                path: metadata_backup_path(backup_root, client, meta),
                file_was_absent: meta.file_was_absent,
            },
            false,
            meta.file_was_absent,
        )
    } else {
        let backup = backup_existing(&config_path, backup_root, client)?;
        let absent = backup.file_was_absent;
        (backup, true, absent)
    };

    let metadata = ImportMetadata {
        version: 1,
        client_id: client.id().to_string(),
        config_path: config_path.display().to_string(),
        backup_file_name: backup
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .expect("backup path has a file name")
            .to_string(),
        file_was_absent: backup.file_was_absent,
        endpoint: ep.addr.clone(),
        token_fingerprint: sha256_hex(ep.token.as_bytes()),
    };
    let metadata_path = metadata_path(backup_root, client);
    let metadata_bytes =
        serde_json::to_vec_pretty(&metadata).map_err(|e| format!("序列化接入元数据失败: {e}"))?;
    if let Err(err) = atomic_write(&metadata_path, &metadata_bytes) {
        if backup_created {
            let _ = fs::remove_file(&backup.path);
        }
        return Err(err);
    }
    if let Err(err) = atomic_write(&config_path, content.as_bytes()) {
        if backup_created {
            let _ = fs::remove_file(&metadata_path);
            let _ = fs::remove_file(&backup.path);
        }
        return Err(err);
    }

    // 新的接入已成功提交，旧的手动改配备份不再被元数据引用。
    if !reusable {
        if let Some(old) = prior {
            let _ = fs::remove_file(metadata_backup_path(backup_root, client, &old));
        }
    }

    let backup_path = (!backup.file_was_absent && backup.path.is_file())
        .then(|| backup.path.display().to_string());
    Ok(ImportOutcome {
        client_id: client.id().to_string(),
        config_path: config_path.display().to_string(),
        backup_path,
        backup_created,
        config_was_absent,
        changes,
    })
}

/// 关闭开关：恢复接入前的备份。没有备份时只移除本网关写入的键。
pub fn rollback(
    client: ImportClient,
    home: &Path,
    backup_root: &Path,
    ep: &Endpoints,
) -> Result<RollbackOutcome, String> {
    let _transaction = import_lock();
    let config_path = client.config_path(home);
    let outcome = |restored_from: Option<PathBuf>| RollbackOutcome {
        client_id: client.id().to_string(),
        config_path: config_path.display().to_string(),
        restored_from: restored_from.map(|p| p.display().to_string()),
    };

    let metadata = read_metadata(backup_root, client)
        .filter(|meta| Path::new(&meta.config_path) == config_path.as_path());
    if let Some(meta) = metadata.as_ref() {
        let backup_path = metadata_backup_path(backup_root, client, meta);
        if backup_path.is_file() {
            if meta.file_was_absent {
                // 接入前没有配置文件：断开即删除。
                if config_path.exists() {
                    fs::remove_file(&config_path).map_err(|e| {
                        format!("删除配置文件失败 ({}): {e}", config_path.display())
                    })?;
                }
            } else {
                let content = fs::read(&backup_path)
                    .map_err(|e| format!("读取备份失败 ({}): {e}", backup_path.display()))?;
                atomic_write(&config_path, &content)?;
            }
            // 先移除元数据，避免备份清理失败后再次误恢复同一份旧文件。
            fs::remove_file(metadata_path(backup_root, client))
                .map_err(|e| format!("清理接入元数据失败: {e}"))?;
            fs::remove_file(&backup_path).map_err(|e| format!("清理已恢复的备份失败: {e}"))?;
            return Ok(outcome(Some(backup_path)));
        }
    }

    // 没有备份（例如备份目录被手动清理过）：只撤掉本网关写入的部分。
    // 若元数据仍在，用它记录的接入地址识别，而不是当前可能已变化的监听地址。
    let fallback_addr = metadata
        .as_ref()
        .map(|meta| meta.endpoint.as_str())
        .unwrap_or(&ep.addr);
    let fallback_ep = Endpoints::new(fallback_addr, "");
    let raw = client.read_raw(home)?;
    match raw {
        None if metadata.as_ref().is_some_and(|meta| meta.file_was_absent) => {
            fs::remove_file(metadata_path(backup_root, client))
                .map_err(|e| format!("清理接入元数据失败: {e}"))?;
            Ok(outcome(None))
        }
        Some(raw) => {
            if !client.status_from_raw(Some(&raw), &fallback_ep).imported {
                return Err(format!("{} 当前未接入本网关", client.display_name()));
            }
            let content = for_each_client!(client, C => C::strip(&raw, &fallback_ep))?;
            atomic_write(&config_path, content.as_bytes())?;
            if metadata.is_some() {
                fs::remove_file(metadata_path(backup_root, client))
                    .map_err(|e| format!("清理接入元数据失败: {e}"))?;
            }
            Ok(outcome(None))
        }
        None => Err(format!("{} 当前未接入本网关", client.display_name())),
    }
}

// ---------------------------------------------------------------------------
// 供各客户端模块共用的 JSON 小工具
// ---------------------------------------------------------------------------

pub(crate) mod json {
    use super::strip_bom;
    use serde_json::{Map, Value};

    /// 以带缩进的 JSON 文本输出。
    pub fn to_text(obj: &Map<String, Value>) -> String {
        match serde_json::to_string_pretty(&Value::Object(obj.clone())) {
            Ok(text) => text,
            Err(_) => "{}".to_string(),
        }
    }

    /// 解析顶层 JSON 对象；空文件视为空对象。
    pub fn parse_object(raw: &str, what: &str) -> Result<Map<String, Value>, String> {
        if raw.trim().is_empty() {
            return Ok(Map::new());
        }
        let val: Value = serde_json::from_str(strip_bom(raw))
            .map_err(|e| format!("{what}不是有效 JSON: {e}"))?;
        match val {
            Value::Object(map) => Ok(map),
            _ => Err(format!("{what}顶层必须是 JSON 对象")),
        }
    }

    /// 按路径逐层取出字符串字段。
    pub fn str_at<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
        let mut cur: &Value = obj.get(*keys.first()?)?;
        for k in &keys[1..] {
            cur = cur.get(*k)?;
        }
        cur.as_str()
    }

    /// 把 `obj[keys[0]].…[keys[last]]` 设为字符串，路径中间缺失或类型不对的层重建为对象。
    /// 返回被替换掉的旧值（类型不对时旧值不是字符串，返回 `None`）。
    pub fn set_str(obj: &mut Map<String, Value>, keys: &[&str], value: &str) -> Option<String> {
        let mut cur = obj;
        let (last, lead) = keys.split_last().expect("non-empty key path");
        for k in lead {
            let slot = cur
                .entry(k.to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if !slot.is_object() {
                *slot = Value::Object(Map::new());
            }
            cur = slot.as_object_mut().expect("object just ensured");
        }
        let old = match cur.get(*last) {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        };
        cur.insert(last.to_string(), Value::String(value.to_string()));
        old
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempHome {
        dir: PathBuf,
        home: PathBuf,
    }

    impl TempHome {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "mr_import_test_{tag}_{}_{}",
                std::process::id(),
                now_millis()
            ));
            let home = dir.join("home");
            fs::create_dir_all(&home).expect("temp home");
            Self { dir, home }
        }
        fn home(&self) -> &Path {
            &self.home
        }
        fn backups(&self) -> PathBuf {
            self.dir.join("backups")
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    const ADDR: &str = "127.0.0.1:8787";
    const TOKEN: &str = "mr_tok_test_0123456789abcdef";

    fn ep() -> Endpoints {
        Endpoints::new(ADDR, TOKEN)
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).expect("read config")
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    use serde_json::Value;

    fn parse(text: &str) -> Value {
        serde_json::from_str(strip_bom(text)).expect("valid json")
    }

    /// 四个客户端共有的行为：接入 → 断开恢复原文 → 不再接入。
    #[test]
    fn connect_then_disconnect_restores_original_bytes() {
        let originals: [(ImportClient, &str); 4] = [
            (
                ImportClient::ClaudeCode,
                "{\"env\":{\"ANTHROPIC_BASE_URL\":\"https://api.anthropic.com\"}}\n",
            ),
            (
                ImportClient::CodexCli,
                "# my codex config\nmodel = \"gpt-5\"\nmodel_provider = \"openai\"\n",
            ),
            (
                ImportClient::Antigravity,
                "{\"theme\":\"dark\",\"gateway\":{\"enabled\":false,\"url\":\"http://127.0.0.1:3425\"}}\n",
            ),
            (
                ImportClient::OpenCode,
                "{\"theme\":\"gis\",\"model\":\"anthropic/claude-sonnet-4-5\"}\n",
            ),
        ];
        for (client, original) in originals {
            let t = TempHome::new("roundtrip");
            let path = client.config_path(t.home());
            write(&path, original);

            let out = apply(client, t.home(), &t.backups(), &ep()).unwrap();
            assert!(out.backup_path.is_some(), "{client:?}");
            assert!(out.backup_created, "{client:?}");
            assert!(!out.config_was_absent, "{client:?}");
            assert!(is_imported(client, t.home(), ADDR), "{client:?}");
            assert_ne!(read(&path), original, "{client:?}");
            assert!(has_backup(&t.backups(), client), "{client:?}");
            // 返回给前端的结果里不得出现明文令牌
            assert!(!format!("{out:?}").contains(TOKEN), "{client:?}");

            let rb = rollback(client, t.home(), &t.backups(), &ep()).unwrap();
            assert!(rb.restored_from.is_some(), "{client:?}");
            assert_eq!(read(&path), original, "{client:?}");
            assert!(!is_imported(client, t.home(), ADDR), "{client:?}");
            assert!(!has_backup(&t.backups(), client), "{client:?}");
        }
    }

    /// 接入前没有配置文件：接入时创建，断开时删除。
    #[test]
    fn fresh_home_creates_then_removes_config() {
        for client in ImportClient::ALL {
            let t = TempHome::new("fresh");
            let path = client.config_path(t.home());
            assert!(!path.exists());

            let out = apply(client, t.home(), &t.backups(), &ep()).unwrap();
            assert!(out.backup_path.is_none(), "{client:?}");
            assert!(out.backup_created, "{client:?}");
            assert!(out.config_was_absent, "{client:?}");
            assert!(path.is_file(), "{client:?}");
            assert!(is_imported(client, t.home(), ADDR), "{client:?}");
            assert!(has_backup(&t.backups(), client), "{client:?}");

            rollback(client, t.home(), &t.backups(), &ep()).unwrap();
            assert!(!path.exists(), "{client:?}");
            assert!(!has_backup(&t.backups(), client), "{client:?}");
        }
    }

    /// 已接入状态下再次打开开关（换端口/换令牌）：不得覆盖接入前的原备份。
    #[test]
    fn reconnect_keeps_the_original_backup() {
        let t = TempHome::new("reconnect");
        let path = ImportClient::ClaudeCode.config_path(t.home());
        let original = "{\"permissions\":{\"allow\":[\"Bash\"]}}\n";
        write(&path, original);

        apply(ImportClient::ClaudeCode, t.home(), &t.backups(), &ep()).unwrap();
        let other = Endpoints::new("127.0.0.1:9999", "another-token-value-0000000");
        let second = apply(ImportClient::ClaudeCode, t.home(), &t.backups(), &other).unwrap();
        assert!(second.backup_path.is_some());
        assert!(!second.backup_created);
        assert!(!second.config_was_absent);
        assert_eq!(
            list_backups(&t.backups(), ImportClient::ClaudeCode).len(),
            1
        );
        assert!(is_imported(
            ImportClient::ClaudeCode,
            t.home(),
            "127.0.0.1:9999"
        ));
        assert!(!is_imported(ImportClient::ClaudeCode, t.home(), ADDR));

        rollback(ImportClient::ClaudeCode, t.home(), &t.backups(), &other).unwrap();
        assert_eq!(read(&path), original);
    }

    #[test]
    fn route_model_connect_detect_switch_and_restore_original_backup() {
        let originals: [(ImportClient, &str); 4] = [
            (
                ImportClient::ClaudeCode,
                "{\"permissions\":{\"allow\":[\"Read\"]}}\n",
            ),
            (
                ImportClient::CodexCli,
                "# original\nmodel = \"gpt-5\"\nmodel_provider = \"openai\"\n",
            ),
            (ImportClient::Antigravity, "{\"theme\":\"dark\"}\n"),
            (
                ImportClient::OpenCode,
                "{\"theme\":\"gis\",\"model\":\"anthropic/sonnet\"}\n",
            ),
        ];
        for (client, original) in originals {
            let t = TempHome::new("route_roundtrip");
            let path = client.config_path(t.home());
            write(&path, original);
            let groups = vec![
                RouteGroupModel {
                    id: "first".into(),
                    name: "首选组".into(),
                },
                RouteGroupModel {
                    id: "second".into(),
                    name: "备用组".into(),
                },
            ];
            let group_target = |id: &str| {
                Endpoints::with_target(ADDR, TOKEN, &format!("route/{id}"), groups.clone())
            };

            apply(client, t.home(), &t.backups(), &ep()).unwrap();
            let metadata = read_metadata(&t.backups(), client).unwrap();
            let backup_path = metadata_backup_path(&t.backups(), client, &metadata);
            let original_backup = fs::read(&backup_path).unwrap();
            apply(client, t.home(), &t.backups(), &group_target("first")).unwrap();
            apply(client, t.home(), &t.backups(), &group_target("second")).unwrap();

            assert_eq!(
                client_status(client, t.home(), ADDR).model.as_deref(),
                Some("route/second"),
                "{client:?}"
            );
            assert_eq!(
                fs::read(&backup_path).unwrap(),
                original_backup,
                "{client:?}"
            );
            assert_eq!(
                fs::read(&backup_path).unwrap(),
                original.as_bytes(),
                "{client:?}"
            );
            let disconnected =
                rollback(client, t.home(), &t.backups(), &group_target("second")).unwrap();
            assert!(disconnected.restored_from.is_some(), "{client:?}");
            assert_eq!(read(&path).as_bytes(), original.as_bytes(), "{client:?}");
        }
    }

    #[test]
    fn route_model_without_backup_disconnect_removes_gateway_keys_for_all_clients() {
        for client in ImportClient::ALL {
            let t = TempHome::new("route_strip");
            let path = client.config_path(t.home());
            let original = match client {
                ImportClient::ClaudeCode | ImportClient::Antigravity | ImportClient::OpenCode => {
                    "{\"keep\":\"yes\"}\n"
                }
                ImportClient::CodexCli => {
                    "# keep this comment\nproject_doc_max_bytes = 123\nmodel = \"gpt-5\"\n"
                }
            };
            write(&path, original);
            let route_ep = Endpoints::with_target(
                ADDR,
                TOKEN,
                "route/team",
                vec![RouteGroupModel {
                    id: "team".into(),
                    name: "团队".into(),
                }],
            );
            apply(client, t.home(), &t.backups(), &route_ep).unwrap();
            fs::remove_dir_all(t.backups()).unwrap();

            let disconnected = rollback(client, t.home(), &t.backups(), &route_ep).unwrap();
            assert!(disconnected.restored_from.is_none(), "{client:?}");
            assert!(
                !client_status(client, t.home(), ADDR).imported,
                "{client:?}"
            );
            let raw = read(&path);
            match client {
                ImportClient::ClaudeCode => {
                    let obj = parse(&raw);
                    assert!(obj.get("env").is_none(), "{raw}");
                    assert_eq!(obj["keep"], "yes");
                }
                ImportClient::CodexCli => {
                    let doc = raw.parse::<toml_edit::DocumentMut>().unwrap();
                    assert!(doc.get("model").is_none());
                    assert!(doc.get("model_provider").is_none());
                    assert!(doc.get("model_providers").is_none());
                    assert_eq!(doc["project_doc_max_bytes"].as_integer(), Some(123));
                }
                ImportClient::Antigravity => {
                    let obj = parse(&raw);
                    assert!(obj["models"].get("defaultModelId").is_none());
                    assert!(obj["gateway"].get("url").is_none());
                    assert_eq!(obj["gateway"]["enabled"], Value::Bool(false));
                    assert_eq!(obj["keep"], "yes");
                }
                ImportClient::OpenCode => {
                    let obj = parse(&raw);
                    assert!(obj["provider"].get("model-router").is_none());
                    assert!(obj.get("model").is_none());
                    assert_eq!(obj["keep"], "yes");
                }
            }
        }
    }

    /// 备份丢失时断开：只撤掉本网关写入的部分，其余设置保留。
    #[test]
    fn disconnect_without_backup_strips_only_gateway_keys() {
        let t = TempHome::new("strip");
        let path = ImportClient::Antigravity.config_path(t.home());
        write(
            &path,
            "{\"theme\":\"dark\",\"gateway\":{\"enabled\":false,\"url\":\"http://127.0.0.1:3425\",\"apiKey\":\"old\"}}\n",
        );
        apply(ImportClient::Antigravity, t.home(), &t.backups(), &ep()).unwrap();
        fs::remove_dir_all(t.backups()).unwrap();

        let rb = rollback(ImportClient::Antigravity, t.home(), &t.backups(), &ep()).unwrap();
        assert!(rb.restored_from.is_none());
        let obj = parse(&read(&path));
        assert_eq!(obj["theme"], "dark");
        assert_eq!(obj["gateway"]["enabled"], Value::Bool(false));
        assert!(obj["gateway"].get("apiKey").is_none());
        assert!(obj["gateway"].get("url").is_none());
        assert!(!is_imported(ImportClient::Antigravity, t.home(), ADDR));

        // 未接入时断开必须报错，而不是改动文件
        let before = read(&path);
        assert!(rollback(ImportClient::Antigravity, t.home(), &t.backups(), &ep()).is_err());
        assert_eq!(read(&path), before);
    }

    /// 现有配置损坏时接入必须失败，且原文件与备份目录都不被改动。
    #[test]
    fn invalid_existing_file_is_not_destroyed() {
        let t = TempHome::new("invalid");
        let path = ImportClient::ClaudeCode.config_path(t.home());
        write(&path, "{ not valid json !!!");
        let err = apply(ImportClient::ClaudeCode, t.home(), &t.backups(), &ep())
            .expect_err("invalid JSON must fail");
        assert!(err.contains("JSON"));
        assert_eq!(read(&path), "{ not valid json !!!");
        assert!(!has_backup(&t.backups(), ImportClient::ClaudeCode));

        let cpath = ImportClient::CodexCli.config_path(t.home());
        write(&cpath, "model = [broken");
        assert!(apply(ImportClient::CodexCli, t.home(), &t.backups(), &ep()).is_err());
        assert_eq!(read(&cpath), "model = [broken");
    }

    /// 带 UTF-8 BOM 的现有配置（PowerShell 写出的）可以正常读取与接入。
    #[test]
    fn bom_in_existing_file_is_tolerated() {
        let t = TempHome::new("bom");
        let path = ImportClient::ClaudeCode.config_path(t.home());
        write(&path, "\u{feff}{\"env\":{\"CUSTOM_VAR\":\"keep-me\"}}\n");

        apply(ImportClient::ClaudeCode, t.home(), &t.backups(), &ep()).unwrap();
        let obj = parse(&read(&path));
        assert_eq!(obj["env"]["CUSTOM_VAR"], "keep-me");
        assert_eq!(obj["env"]["ANTHROPIC_BASE_URL"], format!("http://{ADDR}"));
        assert_eq!(obj["env"]["ANTHROPIC_AUTH_TOKEN"], TOKEN);
        assert!(is_imported(ImportClient::ClaudeCode, t.home(), ADDR));

        rollback(ImportClient::ClaudeCode, t.home(), &t.backups(), &ep()).unwrap();
        assert!(
            read(&path).starts_with('\u{feff}'),
            "备份应逐字节恢复原文件"
        );
    }

    /// Claude Code：会绕过网关的顶层键被移除，其它设置保留。
    #[test]
    fn claude_removes_conflicting_keys_and_keeps_the_rest() {
        let t = TempHome::new("claude_merge");
        let path = ImportClient::ClaudeCode.config_path(t.home());
        write(
            &path,
            "{\"permissions\":{\"allow\":[\"Bash\"]},\"apiKey\":\"sk-old\",\"apiBaseUrl\":\"https://api.anthropic.com\",\"env\":{\"ANTHROPIC_API_KEY\":\"sk-old-key\",\"ANTHROPIC_MODEL\":\"claude-sonnet-4-5\"}}\n",
        );

        let out = apply(ImportClient::ClaudeCode, t.home(), &t.backups(), &ep()).unwrap();
        let obj = parse(&read(&path));
        assert_eq!(obj["permissions"]["allow"][0], "Bash");
        assert!(obj.get("apiKey").is_none());
        assert!(obj.get("apiBaseUrl").is_none());
        assert!(obj["env"].get("ANTHROPIC_API_KEY").is_none());
        assert_eq!(
            obj["env"]["ANTHROPIC_MODEL"],
            "rostercast-auto/claude-sonnet-4-6"
        );
        assert_eq!(
            obj["env"]["ANTHROPIC_DEFAULT_OPUS_MODEL"],
            "rostercast-strong/claude-opus-4-6"
        );
        assert!(out.changes.iter().any(|c| c.contains("ANTHROPIC_API_KEY")));
        assert!(!out.changes.iter().any(|c| c.contains(TOKEN)));

        let st = client_status(ImportClient::ClaudeCode, t.home(), ADDR);
        assert!(st.imported);
        assert_eq!(st.model.as_deref(), Some("auto"));
    }

    /// 指向别的网关（如 magpie 的 3425）时：显示「未接入」并报告它指向哪里。
    #[test]
    fn config_pointing_elsewhere_is_reported_as_not_imported() {
        let t = TempHome::new("elsewhere");
        let path = ImportClient::Antigravity.config_path(t.home());
        write(
            &path,
            "{\"models\":{\"defaultModelId\":\"magpie-auto\"},\"gateway\":{\"enabled\":true,\"url\":\"http://127.0.0.1:3425\",\"wireProtocol\":\"openai\"}}\n",
        );
        let st = client_status(ImportClient::Antigravity, t.home(), ADDR);
        assert!(!st.imported);
        assert_eq!(st.points_to.as_deref(), Some("http://127.0.0.1:3425"));
        assert_eq!(st.model.as_deref(), Some("magpie-auto"));
    }

    /// Codex：保留注释与其它 provider；断开后它们原样还在。
    #[test]
    fn codex_keeps_comments_and_other_providers() {
        let t = TempHome::new("codex");
        let path = ImportClient::CodexCli.config_path(t.home());
        let original = "# my codex config\nmodel = \"gpt-5\"\nmodel_provider = \"openai\"\n\n[model_providers.openai]\nname = \"OpenAI\"\nbase_url = \"https://api.openai.com/v1\"\nwire_api = \"responses\"\nenv_key = \"OPENAI_API_KEY\"\n";
        write(&path, original);

        apply(ImportClient::CodexCli, t.home(), &t.backups(), &ep()).unwrap();
        let raw = read(&path);
        assert!(raw.contains("# my codex config"));
        let doc = raw.parse::<toml_edit::DocumentMut>().unwrap();
        assert_eq!(doc["model"].as_str(), Some("auto"));
        assert_eq!(doc["model_provider"].as_str(), Some("model-router"));
        assert_eq!(
            doc["model_providers"]["openai"]["env_key"].as_str(),
            Some("OPENAI_API_KEY")
        );
        assert_eq!(
            doc["model_providers"]["model-router"]["base_url"].as_str(),
            Some("http://127.0.0.1:8787/v1")
        );
        assert_eq!(
            doc["model_providers"]["model-router"]["experimental_bearer_token"].as_str(),
            Some(TOKEN)
        );

        rollback(ImportClient::CodexCli, t.home(), &t.backups(), &ep()).unwrap();
        assert_eq!(read(&path), original);
    }

    #[test]
    fn codex_desktop_and_cli_share_one_backup_transaction() {
        let t = TempHome::new("codex_shared");
        let desktop = ImportClient::parse("codex-desktop").unwrap();
        let cli = ImportClient::parse("codex-cli").unwrap();
        assert_eq!(desktop, cli);
        let path = desktop.config_path(t.home());
        let original = "# existing provider\nmodel = \"gpt-5\"\n";
        write(&path, original);
        let auth = path.with_file_name("auth.json");
        write(&auth, "{\"test\":true}\n");

        let first = apply(desktop, t.home(), &t.backups(), &ep()).unwrap();
        let refreshed = apply(cli, t.home(), &t.backups(), &ep()).unwrap();
        assert!(first.backup_created);
        assert!(!refreshed.backup_created);
        assert_eq!(first.backup_path, refreshed.backup_path);
        assert!(
            inspect_client(cli, t.home(), &t.backups(), ADDR, None)
                .status
                .imported
        );
        rollback(cli, t.home(), &t.backups(), &ep()).unwrap();
        assert_eq!(read(&path), original);
        assert_eq!(read(&auth), "{\"test\":true}\n");
        assert!(!inspect_client(desktop, t.home(), &t.backups(), ADDR, None).managed);
    }

    /// 孤立备份文件不能冒充当前接入；重新接入必须备份用户后来修改的 B。
    #[test]
    fn stale_backup_file_is_never_reused_without_metadata() {
        let t = TempHome::new("stale_backup");
        let client = ImportClient::ClaudeCode;
        let path = client.config_path(t.home());
        write(&path, "{\"permissions\":{\"allow\":[\"Bash\"]}}\n");
        apply(client, t.home(), &t.backups(), &ep()).unwrap();
        fs::remove_file(metadata_path(&t.backups(), client)).unwrap();
        let changed = "{\"permissions\":{\"allow\":[\"Read\"]}}\n";
        write(&path, changed);

        let out = apply(client, t.home(), &t.backups(), &ep()).unwrap();
        assert!(out.backup_created);
        rollback(client, t.home(), &t.backups(), &ep()).unwrap();
        assert_eq!(read(&path), changed);
        assert!(!has_backup(&t.backups(), client));
    }

    /// 写入失败时，含令牌的临时文件必须被删除。
    #[test]
    fn failed_atomic_write_removes_secret_temp_file() {
        let t = TempHome::new("temp_cleanup");
        let destination = t.dir.join("locked-destination");
        fs::create_dir_all(&destination).unwrap();
        let err = atomic_write(&destination, b"secret-token-value").expect_err("rename must fail");
        assert!(err.contains("写入配置失败"), "{err}");
        let leftovers: Vec<_> = fs::read_dir(&t.dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name())
            .filter(|name| name.to_string_lossy().contains("model-router.tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temporary token files left behind: {leftovers:?}"
        );
    }

    /// 元数据固定实际写入地址与令牌指纹：端口变化不影响断开，令牌轮换会被发现。
    #[test]
    fn metadata_survives_port_changes_and_detects_token_rotation() {
        let t = TempHome::new("metadata");
        let client = ImportClient::Antigravity;
        let path = client.config_path(t.home());
        let original = "{\"theme\":\"dark\"}\n";
        write(&path, original);
        apply(client, t.home(), &t.backups(), &ep()).unwrap();

        let current = sha256_hex(TOKEN.as_bytes());
        let inspected = inspect_client(
            client,
            t.home(),
            &t.backups(),
            "127.0.0.1:9999",
            Some(&current),
        );
        assert!(inspected.managed);
        assert!(inspected.has_backup);
        assert!(inspected.auth_current);
        assert!(inspected.status.imported);

        let rotated = sha256_hex(b"different-token");
        let inspected = inspect_client(
            client,
            t.home(),
            &t.backups(),
            "127.0.0.1:9999",
            Some(&rotated),
        );
        assert!(!inspected.auth_current);
        assert!(inspected.status.imported);

        rollback(
            client,
            t.home(),
            &t.backups(),
            &Endpoints::new("127.0.0.1:9999", ""),
        )
        .unwrap();
        assert_eq!(read(&path), original);
    }

    #[test]
    fn displayed_urls_strip_credentials_query_and_fragment() {
        assert_eq!(
            sanitize_display_url("https://user:secret@proxy.example/v1?api_key=secret#part"),
            "https://proxy.example/v1"
        );
    }
}
