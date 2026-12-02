//! Local semantic routing (L2a feedback memory k-NN + L2b role prototype cosine similarity).
//!
//! Uses a pluggable `SemanticEmbedder` trait with a zero-dependency 384-dim multilingual
//! subword + CJK n-gram embedder by default (sub-millisecond, offline, cross-platform),
//! and exposes `OnnxEmbedderConfig` for plugging in local ONNX Runtime weights (e.g.
//! BGE-small / Multilingual-E5-small) without breaking offline/locked builds.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Serialize};

use crate::config::{RouteGroup, RouteMember};
use crate::telemetry::now_unix_ms;

pub const DEFAULT_EMBEDDING_DIM: usize = 384;
const MAX_PREVIEW_CHARS: usize = 160;
const MAX_MEMORY_ENTRIES: usize = 512;
const MAX_ROLE_PROTOTYPE_CACHE_ENTRIES: usize = 256;
const KNN_TOP_K: usize = 3;

static MEMORY_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnnxEmbedderConfig {
    pub model_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokenizer_path: Option<String>,
    #[serde(default = "default_onnx_dim")]
    pub dim: usize,
    #[serde(default = "default_onnx_max_seq_len")]
    pub max_seq_len: usize,
}

fn default_onnx_dim() -> usize {
    DEFAULT_EMBEDDING_DIM
}

fn default_onnx_max_seq_len() -> usize {
    256
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticRoutingConfig {
    /// Enables L2b local semantic role-prototype matching when L1 rules/roles abstain.
    /// L2a user-authored feedback semantic memory is always active whenever entries exist.
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_memory_min_similarity")]
    pub memory_min_similarity: f32,
    #[serde(default = "default_memory_min_margin")]
    pub memory_min_margin: f32,
    #[serde(default = "default_role_min_similarity")]
    pub role_min_similarity: f32,
    #[serde(default = "default_role_min_margin")]
    pub role_min_margin: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onnx: Option<OnnxEmbedderConfig>,
}

impl Default for SemanticRoutingConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            memory_min_similarity: default_memory_min_similarity(),
            memory_min_margin: default_memory_min_margin(),
            role_min_similarity: default_role_min_similarity(),
            role_min_margin: default_role_min_margin(),
            onnx: None,
        }
    }
}

fn default_memory_min_similarity() -> f32 {
    0.48
}

fn default_memory_min_margin() -> f32 {
    0.06
}

fn default_role_min_similarity() -> f32 {
    0.25
}

fn default_role_min_margin() -> f32 {
    0.06
}

pub trait SemanticEmbedder: Send + Sync {
    fn dim(&self) -> usize;
    fn backend_name(&self) -> &'static str;
    fn model_path(&self) -> Option<&str> {
        None
    }
    fn embed(&self, text: &str) -> Vec<f32>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticEngineStatus {
    pub backend: String,
    pub dim: usize,
    pub onnx_compiled: bool,
    pub onnx_loaded: bool,
    pub model_path: Option<String>,
    pub memory_count: usize,
}

#[cfg(feature = "onnx-embed")]
pub struct OnnxSemanticEmbedder {
    session: Mutex<ort::session::Session>,
    tokenizer: tokenizers::Tokenizer,
    dim: usize,
    max_seq_len: usize,
    needs_token_type_ids: bool,
    model_path: String,
}

#[cfg(feature = "onnx-embed")]
static ONNX_ENV: std::sync::OnceLock<Result<ort::environment::Environment, String>> =
    std::sync::OnceLock::new();

#[cfg(feature = "onnx-embed")]
fn shared_onnx_env() -> Result<&'static ort::environment::Environment, String> {
    ONNX_ENV
        .get_or_init(|| {
            ort::init()
                .with_name("rostercast")
                .build()
                .map_err(|e| format!("failed to initialize ONNX Runtime environment: {e}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

#[cfg(feature = "onnx-embed")]
impl OnnxSemanticEmbedder {
    pub fn from_config(cfg: &OnnxEmbedderConfig) -> Result<Self, String> {
        let model_path = PathBuf::from(&cfg.model_path);
        if !model_path.exists() {
            return Err(format!(
                "ONNX model file not found: {}",
                model_path.display()
            ));
        }
        let tokenizer_path = match &cfg.tokenizer_path {
            Some(p) if !p.trim().is_empty() => PathBuf::from(p),
            _ => model_path
                .parent()
                .map(|dir| dir.join("tokenizer.json"))
                .unwrap_or_else(|| PathBuf::from("tokenizer.json")),
        };
        if !tokenizer_path.exists() {
            return Err(format!(
                "tokenizer.json not found at: {}",
                tokenizer_path.display()
            ));
        }
        let mut tokenizer = tokenizers::Tokenizer::from_file(&tokenizer_path)
            .map_err(|e| format!("failed to load tokenizer.json: {e}"))?;
        let max_seq_len = cfg.max_seq_len.clamp(32, 512);
        let _ = tokenizer.with_truncation(Some(tokenizers::TruncationParams {
            max_length: max_seq_len,
            ..Default::default()
        }));

        let env = shared_onnx_env()?;
        let session = ort::session::Session::builder(env)
            .map_err(|e| format!("failed to initialize ONNX Runtime session builder: {e}"))?
            .with_intra_threads(2)
            .map_err(|e| format!("failed to set ONNX thread count: {e}"))?
            .commit_from_file(&model_path)
            .map_err(|e| format!("failed to load ONNX model: {e}"))?;

        let needs_token_type_ids = session
            .inputs()
            .iter()
            .any(|input| input.name() == "token_type_ids");

        let mut embedder = Self {
            session: Mutex::new(session),
            tokenizer,
            dim: cfg.dim.max(32),
            max_seq_len,
            needs_token_type_ids,
            model_path: cfg.model_path.clone(),
        };
        // Probe actual output dimension with a tiny warmup sentence.
        let probe = embedder.embed_inner("hello")?;
        if !probe.is_empty() {
            embedder.dim = probe.len();
        }
        Ok(embedder)
    }

    fn embed_inner(&self, text: &str) -> Result<Vec<f32>, String> {
        let encoding = self
            .tokenizer
            .encode(text, true)
            .map_err(|e| format!("tokenization failed: {e}"))?;
        let seq_len = encoding.len().min(self.max_seq_len);
        if seq_len == 0 {
            return Ok(vec![0.0f32; self.dim]);
        }
        let input_ids: Vec<i64> = encoding.get_ids()[..seq_len]
            .iter()
            .map(|&v| i64::from(v))
            .collect();
        let attention_mask: Vec<i64> = encoding.get_attention_mask()[..seq_len]
            .iter()
            .map(|&v| i64::from(v))
            .collect();
        let token_type_ids: Vec<i64> = encoding.get_type_ids()[..seq_len]
            .iter()
            .map(|&v| i64::from(v))
            .collect();

        let ids_tensor = ort::value::Tensor::from_array(([1usize, seq_len], input_ids))
            .map_err(|e| format!("failed to build input_ids tensor: {e}"))?;
        let mask_tensor =
            ort::value::Tensor::from_array(([1usize, seq_len], attention_mask.clone()))
                .map_err(|e| format!("failed to build attention_mask tensor: {e}"))?;

        let mut session = self.session.lock().expect("onnx session mutex poisoned");
        let outputs = if self.needs_token_type_ids {
            let type_tensor = ort::value::Tensor::from_array(([1usize, seq_len], token_type_ids))
                .map_err(|e| format!("failed to build token_type_ids tensor: {e}"))?;
            session
                .run(ort::inputs![
                    "input_ids" => ids_tensor,
                    "attention_mask" => mask_tensor,
                    "token_type_ids" => type_tensor,
                ])
                .map_err(|e| format!("ONNX inference failed: {e}"))?
        } else {
            session
                .run(ort::inputs![
                    "input_ids" => ids_tensor,
                    "attention_mask" => mask_tensor,
                ])
                .map_err(|e| format!("ONNX inference failed: {e}"))?
        };

        let (shape, data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("failed to extract f32 output tensor: {e}"))?;
        let dims: Vec<usize> = shape.iter().map(|&d| d.max(0) as usize).collect();

        let mut pooled = if dims.len() == 3 && dims[0] >= 1 && dims[1] >= seq_len && dims[2] > 0 {
            // Attention-masked mean pooling over [1, seq_len, hidden_dim].
            let hidden = dims[2];
            let mut sum = vec![0.0f32; hidden];
            let mut mask_sum = 0.0f32;
            for (t, &mask_val) in attention_mask.iter().enumerate() {
                if mask_val > 0 {
                    let offset = t * hidden;
                    for (acc, &val) in sum.iter_mut().zip(&data[offset..offset + hidden]) {
                        *acc += val;
                    }
                    mask_sum += 1.0;
                }
            }
            if mask_sum > 0.0 {
                for v in &mut sum {
                    *v /= mask_sum;
                }
            }
            sum
        } else if dims.len() == 2 && dims[0] >= 1 && dims[1] > 0 {
            data[..dims[1]].to_vec()
        } else {
            return Err(format!("unexpected ONNX output tensor shape: {dims:?}"));
        };

        l2_normalize(&mut pooled);
        Ok(pooled)
    }
}

#[cfg(feature = "onnx-embed")]
impl SemanticEmbedder for OnnxSemanticEmbedder {
    fn dim(&self) -> usize {
        self.dim
    }

    fn backend_name(&self) -> &'static str {
        "onnx_runtime"
    }

    fn model_path(&self) -> Option<&str> {
        Some(&self.model_path)
    }

    fn embed(&self, text: &str) -> Vec<f32> {
        if text.trim().is_empty() {
            return vec![0.0f32; self.dim];
        }
        self.embed_inner(text)
            .unwrap_or_else(|_| vec![0.0f32; self.dim])
    }
}

/// Zero-dependency 384-dim multilingual subword + CJK character n-gram embedder.
/// Produces L2-normalized dense vectors via signed feature hashing (Weinberger trick).
#[derive(Debug, Clone, Copy)]
pub struct MultilingualHashEmbedder {
    dim: usize,
}

impl Default for MultilingualHashEmbedder {
    fn default() -> Self {
        Self {
            dim: DEFAULT_EMBEDDING_DIM,
        }
    }
}

impl MultilingualHashEmbedder {
    pub fn new(dim: usize) -> Self {
        Self { dim: dim.max(32) }
    }
}

impl SemanticEmbedder for MultilingualHashEmbedder {
    fn dim(&self) -> usize {
        self.dim
    }

    fn backend_name(&self) -> &'static str {
        "local_multilingual_hash_384"
    }

    fn embed(&self, text: &str) -> Vec<f32> {
        let mut vec = vec![0.0f32; self.dim];
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return vec;
        }

        let mut latin_buf = String::new();
        let mut cjk_run: Vec<char> = Vec::new();

        let flush_latin = |buf: &mut String, out: &mut [f32]| {
            if buf.is_empty() {
                return;
            }
            let lower = buf.to_ascii_lowercase();
            add_hashed_feature(out, "w:", &lower, 2.0);
            for part in split_identifier_parts(buf) {
                let p = part.to_ascii_lowercase();
                if p.len() >= 2 && p != lower {
                    add_hashed_feature(out, "s:", &p, 1.5);
                }
            }
            let chars: Vec<char> = lower.chars().collect();
            if chars.len() >= 3 {
                let mut tri = String::with_capacity(6);
                for win in chars.windows(3) {
                    tri.clear();
                    tri.extend(win);
                    add_hashed_feature(out, "g3:", &tri, 0.8);
                }
            }
            buf.clear();
        };

        let flush_cjk = |run: &mut Vec<char>, out: &mut [f32]| {
            if run.is_empty() {
                return;
            }
            let mut buf = String::with_capacity(12);
            for &ch in run.iter() {
                buf.clear();
                buf.push(ch);
                add_hashed_feature(out, "c1:", &buf, 0.8);
            }
            for win in run.windows(2) {
                buf.clear();
                buf.extend(win);
                add_hashed_feature(out, "c2:", &buf, 2.2);
            }
            for win in run.windows(3) {
                buf.clear();
                buf.extend(win);
                add_hashed_feature(out, "c3:", &buf, 0.6);
            }
            run.clear();
        };

        for ch in trimmed.chars() {
            if is_cjk(ch) {
                flush_latin(&mut latin_buf, &mut vec);
                cjk_run.push(ch);
            } else if ch.is_alphanumeric() || ch == '_' || ch == '-' {
                flush_cjk(&mut cjk_run, &mut vec);
                latin_buf.push(ch);
            } else {
                flush_latin(&mut latin_buf, &mut vec);
                flush_cjk(&mut cjk_run, &mut vec);
            }
        }
        flush_latin(&mut latin_buf, &mut vec);
        flush_cjk(&mut cjk_run, &mut vec);

        l2_normalize(&mut vec);
        vec
    }
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
    )
}

fn split_identifier_parts(token: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    for seg in token.split(['_', '-']).filter(|s| !s.is_empty()) {
        let mut start = 0usize;
        let bytes = seg.as_bytes();
        for i in 1..bytes.len() {
            if bytes[i].is_ascii_uppercase() && bytes[i - 1].is_ascii_lowercase() {
                parts.push(&seg[start..i]);
                start = i;
            }
        }
        if start < seg.len() {
            parts.push(&seg[start..]);
        }
    }
    parts
}

fn fnv1a_64(prefix: &str, token: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in prefix.as_bytes().iter().chain(token.as_bytes().iter()) {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn add_hashed_feature(out: &mut [f32], prefix: &str, token: &str, weight: f32) {
    let h = fnv1a_64(prefix, token);
    let idx = (h as usize) % out.len();
    let sign = if (h >> 63) == 0 { 1.0f32 } else { -1.0f32 };
    out[idx] += sign * weight;
}

fn l2_normalize(vec: &mut [f32]) {
    let norm_sq: f32 = vec.iter().map(|v| v * v).sum();
    if norm_sq > 0.0 {
        let inv = norm_sq.sqrt().recip();
        for v in vec.iter_mut() {
            *v *= inv;
        }
    }
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SemanticMemoryEntry {
    pub id: String,
    pub route_group: String,
    pub prompt_preview: String,
    pub embedding: Vec<f32>,
    pub target: RouteMember,
    pub created_at_ms: u64,
    #[serde(default)]
    pub hit_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticMemorySummary {
    pub id: String,
    pub route_group: String,
    pub prompt_preview: String,
    pub target: RouteMember,
    pub created_at_ms: u64,
    pub hit_count: u64,
}

impl From<&SemanticMemoryEntry> for SemanticMemorySummary {
    fn from(entry: &SemanticMemoryEntry) -> Self {
        Self {
            id: entry.id.clone(),
            route_group: entry.route_group.clone(),
            prompt_preview: entry.prompt_preview.clone(),
            target: entry.target.clone(),
            created_at_ms: entry.created_at_ms,
            hit_count: entry.hit_count,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SemanticMatchSource {
    Memory { entry_id: String },
    RolePrototype { role_id: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct SemanticMatch {
    pub target: RouteMember,
    pub similarity: f32,
    pub source: SemanticMatchSource,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedMemoryFile {
    version: u32,
    backend: String,
    dim: usize,
    entries: Vec<SemanticMemoryEntry>,
}

#[derive(Debug, Clone)]
struct CachedRolePrototype {
    centroid: Vec<f32>,
    part_vectors: Vec<Vec<f32>>,
    negative_vectors: Vec<Vec<f32>>,
}

#[derive(Debug, Clone)]
struct RolePrototypeCacheEntry {
    parts: Vec<String>,
    negatives: Vec<String>,
    proto: Arc<CachedRolePrototype>,
}

impl RolePrototypeCacheEntry {
    fn matches(&self, parts: &[&str], negatives: &[&str]) -> bool {
        self.parts.len() == parts.len()
            && self.negatives.len() == negatives.len()
            && self
                .parts
                .iter()
                .map(String::as_str)
                .eq(parts.iter().copied())
            && self
                .negatives
                .iter()
                .map(String::as_str)
                .eq(negatives.iter().copied())
    }
}

#[derive(Default)]
struct RolePrototypeCache {
    embedder_generation: u64,
    entries: HashMap<(String, String), RolePrototypeCacheEntry>,
}

pub struct SemanticRouter {
    embedder: RwLock<(Arc<dyn SemanticEmbedder>, u64)>,
    entries: Mutex<Vec<SemanticMemoryEntry>>,
    persist_path: Mutex<Option<PathBuf>>,
    role_proto_cache: Mutex<RolePrototypeCache>,
}

impl Default for SemanticRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl SemanticRouter {
    pub fn new() -> Self {
        Self::with_embedder(Arc::new(MultilingualHashEmbedder::default()))
    }

    pub fn with_embedder(embedder: Arc<dyn SemanticEmbedder>) -> Self {
        Self {
            embedder: RwLock::new((embedder, 0)),
            entries: Mutex::new(Vec::new()),
            persist_path: Mutex::new(None),
            role_proto_cache: Mutex::new(RolePrototypeCache::default()),
        }
    }

    fn active_embedder_with_gen(&self) -> (Arc<dyn SemanticEmbedder>, u64) {
        let guard = self
            .embedder
            .read()
            .expect("semantic embedder lock poisoned");
        (Arc::clone(&guard.0), guard.1)
    }

    fn active_embedder(&self) -> Arc<dyn SemanticEmbedder> {
        self.active_embedder_with_gen().0
    }

    pub fn backend_name(&self) -> &'static str {
        self.active_embedder().backend_name()
    }

    pub fn dim(&self) -> usize {
        self.active_embedder().dim()
    }

    pub fn embed(&self, text: &str) -> Vec<f32> {
        self.active_embedder().embed(text)
    }

    pub fn status(&self) -> SemanticEngineStatus {
        let emb = self.active_embedder();
        let memory_count = self
            .entries
            .lock()
            .expect("semantic memory mutex poisoned")
            .len();
        SemanticEngineStatus {
            backend: emb.backend_name().to_string(),
            dim: emb.dim(),
            onnx_compiled: cfg!(feature = "onnx-embed"),
            onnx_loaded: emb.backend_name() == "onnx_runtime",
            model_path: emb.model_path().map(ToString::to_string),
            memory_count,
        }
    }

    /// Hot-swaps the active embedder, invalidates cached L2b role prototypes,
    /// and re-embeds all persisted memory previews.
    pub fn set_embedder(&self, new_embedder: Arc<dyn SemanticEmbedder>) -> Result<usize, String> {
        let new_gen = {
            let mut guard = self
                .embedder
                .write()
                .expect("semantic embedder lock poisoned");
            let next_gen = guard.1.saturating_add(1);
            *guard = (new_embedder.clone(), next_gen);
            next_gen
        };
        {
            let mut cache = self
                .role_proto_cache
                .lock()
                .expect("role prototype cache mutex poisoned");
            if new_gen >= cache.embedder_generation {
                cache.embedder_generation = new_gen;
                cache.entries.clear();
            }
        }
        let reembedded = {
            let mut entries = self.entries.lock().expect("semantic memory mutex poisoned");
            for entry in entries.iter_mut() {
                entry.embedding = new_embedder.embed(&entry.prompt_preview);
            }
            entries.len()
        };
        self.save_if_attached()?;
        Ok(reembedded)
    }

    pub fn load_onnx_from_config(
        &self,
        cfg: &OnnxEmbedderConfig,
    ) -> Result<SemanticEngineStatus, String> {
        #[cfg(feature = "onnx-embed")]
        {
            let onnx = OnnxSemanticEmbedder::from_config(cfg)?;
            self.set_embedder(Arc::new(onnx))?;
            Ok(self.status())
        }
        #[cfg(not(feature = "onnx-embed"))]
        {
            let _ = cfg;
            Err("此构建未启用 onnx-embed 特性，请使用开启 ONNX 支持的桌面端版本".into())
        }
    }

    pub fn switch_to_hash_fallback(&self) -> Result<SemanticEngineStatus, String> {
        self.set_embedder(Arc::new(MultilingualHashEmbedder::default()))?;
        Ok(self.status())
    }

    /// Attaches a local JSON file for persistent semantic memory and loads any existing entries.
    pub fn attach_storage(&self, path: PathBuf) -> Result<usize, String> {
        let emb = self.active_embedder();
        let mut loaded = Vec::new();
        if path.exists() {
            let raw = std::fs::read_to_string(&path)
                .map_err(|e| format!("failed to read semantic memory file: {e}"))?;
            let parsed: PersistedMemoryFile = serde_json::from_str(&raw)
                .map_err(|e| format!("failed to parse semantic memory file: {e}"))?;
            let expected_dim = emb.dim();
            let same_backend = parsed.backend == emb.backend_name() && parsed.dim == expected_dim;
            for mut entry in parsed.entries {
                if !same_backend || entry.embedding.len() != expected_dim {
                    entry.embedding = emb.embed(&entry.prompt_preview);
                }
                loaded.push(entry);
            }
            if loaded.len() > MAX_MEMORY_ENTRIES {
                let drain = loaded.len() - MAX_MEMORY_ENTRIES;
                loaded.drain(0..drain);
            }
        }
        let count = loaded.len();
        *self.entries.lock().expect("semantic memory mutex poisoned") = loaded;
        *self
            .persist_path
            .lock()
            .expect("semantic path mutex poisoned") = Some(path);
        Ok(count)
    }

    pub fn record_feedback(
        &self,
        route_group: &str,
        prompt_text: &str,
        target: RouteMember,
    ) -> Result<SemanticMemorySummary, String> {
        let group = route_group.trim();
        if group.is_empty() {
            return Err("route_group must not be empty".into());
        }
        let clean = prompt_text.trim();
        if clean.is_empty() {
            return Err("prompt_text must not be empty".into());
        }
        let preview: String = clean.chars().take(MAX_PREVIEW_CHARS).collect();
        let embedding = self.active_embedder().embed(clean);
        let now = now_unix_ms();

        let summary = {
            let mut entries = self.entries.lock().expect("semantic memory mutex poisoned");
            if let Some(existing) = entries
                .iter_mut()
                .find(|e| e.route_group == group && e.prompt_preview == preview)
            {
                existing.target = target;
                existing.embedding = embedding;
                existing.created_at_ms = now;
                SemanticMemorySummary::from(&*existing)
            } else {
                let seq = MEMORY_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
                let entry = SemanticMemoryEntry {
                    id: format!("mem-{now}-{seq}"),
                    route_group: group.to_string(),
                    prompt_preview: preview,
                    embedding,
                    target,
                    created_at_ms: now,
                    hit_count: 0,
                };
                let summary = SemanticMemorySummary::from(&entry);
                if entries.len() >= MAX_MEMORY_ENTRIES {
                    entries.remove(0);
                }
                entries.push(entry);
                summary
            }
        };
        self.save_if_attached()?;
        Ok(summary)
    }

    pub fn list_entries(&self) -> Vec<SemanticMemorySummary> {
        let entries = self.entries.lock().expect("semantic memory mutex poisoned");
        entries
            .iter()
            .rev()
            .map(SemanticMemorySummary::from)
            .collect()
    }

    pub fn delete_entry(&self, id: &str) -> Result<bool, String> {
        let removed = {
            let mut entries = self.entries.lock().expect("semantic memory mutex poisoned");
            let before = entries.len();
            entries.retain(|e| e.id != id);
            entries.len() < before
        };
        if removed {
            self.save_if_attached()?;
        }
        Ok(removed)
    }

    pub fn clear(&self) -> Result<(), String> {
        self.entries
            .lock()
            .expect("semantic memory mutex poisoned")
            .clear();
        self.save_if_attached()
    }

    fn save_if_attached(&self) -> Result<(), String> {
        let path = self
            .persist_path
            .lock()
            .expect("semantic path mutex poisoned")
            .clone();
        let Some(path) = path else {
            return Ok(());
        };
        let entries = self
            .entries
            .lock()
            .expect("semantic memory mutex poisoned")
            .clone();
        let emb = self.active_embedder();
        let file = PersistedMemoryFile {
            version: 1,
            backend: emb.backend_name().to_string(),
            dim: emb.dim(),
            entries,
        };
        let bytes = serde_json::to_vec_pretty(&file)
            .map_err(|e| format!("failed to serialize semantic memory: {e}"))?;
        atomic_write_json(&path, &bytes)
    }

    /// L2a: k-NN lookup against persisted user correction feedback for this route group.
    pub fn match_memory(
        &self,
        group_id: &str,
        text: &str,
        eligible: &[RouteMember],
        min_similarity: f32,
        min_margin: f32,
    ) -> Option<SemanticMatch> {
        if text.trim().is_empty() || eligible.is_empty() {
            return None;
        }
        let query = self.active_embedder().embed(text);
        let mut entries = self.entries.lock().expect("semantic memory mutex poisoned");
        let mut scored: Vec<(usize, f32)> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                (e.route_group == group_id || e.route_group == "*") && eligible.contains(&e.target)
            })
            .map(|(idx, e)| (idx, cosine_similarity(&query, &e.embedding)))
            .filter(|(_, sim)| sim.is_finite() && *sim > 0.0)
            .collect();
        if scored.is_empty() {
            return None;
        }
        scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        scored.truncate(KNN_TOP_K);

        let mut by_member: HashMap<(&str, &str), (f32, usize)> = HashMap::new();
        for &(idx, sim) in &scored {
            let m = &entries[idx].target;
            let key = (m.provider.as_str(), m.id.as_str());
            by_member
                .entry(key)
                .and_modify(|(best, best_idx)| {
                    if sim > *best {
                        *best = sim;
                        *best_idx = idx;
                    }
                })
                .or_insert((sim, idx));
        }
        let mut ranked: Vec<(f32, usize)> = by_member.into_values().collect();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        let (top_sim, top_idx) = ranked[0];
        let second_sim = ranked.get(1).map(|(s, _)| *s).unwrap_or(0.0);
        if top_sim < min_similarity || (ranked.len() > 1 && top_sim - second_sim < min_margin) {
            return None;
        }
        entries[top_idx].hit_count = entries[top_idx].hit_count.saturating_add(1);
        let entry_id = entries[top_idx].id.clone();
        let target = entries[top_idx].target.clone();
        Some(SemanticMatch {
            target,
            similarity: top_sim,
            source: SemanticMatchSource::Memory { entry_id },
        })
    }

    fn get_or_build_role_prototype(
        &self,
        emb: &dyn SemanticEmbedder,
        embedder_gen: u64,
        group_id: &str,
        role_id: &str,
        proto_parts: &[&str],
        neg_parts: &[&str],
    ) -> Arc<CachedRolePrototype> {
        // Fast path: check generation-scoped, content-validated cache under short mutex hold.
        {
            let mut cache = self
                .role_proto_cache
                .lock()
                .expect("role prototype cache mutex poisoned");
            if embedder_gen > cache.embedder_generation {
                cache.embedder_generation = embedder_gen;
                cache.entries.clear();
            } else if embedder_gen == cache.embedder_generation {
                if let Some(entry) = cache
                    .entries
                    .get(&(group_id.to_string(), role_id.to_string()))
                {
                    if entry.matches(proto_parts, neg_parts) {
                        return Arc::clone(&entry.proto);
                    }
                }
            }
        }

        // Cache miss: compute embeddings outside the cache lock so ONNX inference
        // does not stall concurrent cache lookups.
        let mut centroid = vec![0.0f32; emb.dim()];
        let mut part_vectors = Vec::with_capacity(proto_parts.len());
        for part in proto_parts {
            let v = emb.embed(part);
            for (c, x) in centroid.iter_mut().zip(v.iter()) {
                *c += *x;
            }
            part_vectors.push(v);
        }
        l2_normalize(&mut centroid);

        let negative_vectors: Vec<Vec<f32>> = neg_parts.iter().map(|neg| emb.embed(neg)).collect();
        let proto = Arc::new(CachedRolePrototype {
            centroid,
            part_vectors,
            negative_vectors,
        });

        // Commit back only if this embedder generation is still current.
        {
            let mut cache = self
                .role_proto_cache
                .lock()
                .expect("role prototype cache mutex poisoned");
            if embedder_gen > cache.embedder_generation {
                cache.embedder_generation = embedder_gen;
                cache.entries.clear();
            }
            if embedder_gen == cache.embedder_generation {
                let key = (group_id.to_string(), role_id.to_string());
                if !cache.entries.contains_key(&key)
                    && cache.entries.len() >= MAX_ROLE_PROTOTYPE_CACHE_ENTRIES
                {
                    cache.entries.clear();
                }
                cache.entries.insert(
                    key,
                    RolePrototypeCacheEntry {
                        parts: proto_parts.iter().map(|s| (*s).to_string()).collect(),
                        negatives: neg_parts.iter().map(|s| (*s).to_string()).collect(),
                        proto: Arc::clone(&proto),
                    },
                );
            }
        }

        proto
    }

    /// L2b: Cosine similarity against role descriptions + positive/negative examples.
    /// Role prototype vectors and centroids are cached per `(group_id, role_id)` and
    /// automatically invalidated on role text edits or embedder hot-swaps.
    pub fn match_role_prototypes(
        &self,
        group: &RouteGroup,
        text: &str,
        eligible: &[RouteMember],
        min_similarity: f32,
        min_margin: f32,
    ) -> Option<SemanticMatch> {
        if text.trim().is_empty() || eligible.is_empty() || group.roles.is_empty() {
            return None;
        }
        let (emb, embedder_gen) = self.active_embedder_with_gen();
        let query = emb.embed(text);
        let mut best_by_member: HashMap<(&str, &str), (f32, String, RouteMember)> = HashMap::new();

        for role in &group.roles {
            if !eligible.contains(&role.target) {
                continue;
            }
            let mut proto_parts: Vec<&str> = Vec::new();
            if !role.name.trim().is_empty() {
                proto_parts.push(role.name.trim());
            }
            if let Some(desc) = role
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                proto_parts.push(desc);
            }
            for ex in &role.positive_examples {
                if !ex.trim().is_empty() {
                    proto_parts.push(ex.trim());
                }
            }
            if proto_parts.is_empty() {
                continue;
            }
            let neg_parts: Vec<&str> = role
                .negative_examples
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect();

            let proto = self.get_or_build_role_prototype(
                emb.as_ref(),
                embedder_gen,
                &group.id,
                &role.id,
                &proto_parts,
                &neg_parts,
            );
            let max_part_sim = proto
                .part_vectors
                .iter()
                .map(|v| cosine_similarity(&query, v))
                .fold(0.0f32, f32::max);
            // Multi-prototype matching: take the stronger of the role centroid and its
            // closest individual description/example prototype so diverse roles aren't diluted.
            let mut sim = cosine_similarity(&query, &proto.centroid).max(max_part_sim);

            if !proto.negative_vectors.is_empty() {
                let max_neg = proto
                    .negative_vectors
                    .iter()
                    .map(|v| cosine_similarity(&query, v))
                    .fold(0.0f32, f32::max);
                if max_neg > sim {
                    sim -= (max_neg - sim) * 0.5;
                }
            }

            let key = (role.target.provider.as_str(), role.target.id.as_str());
            best_by_member
                .entry(key)
                .and_modify(|(best, role_id, _)| {
                    if sim > *best {
                        *best = sim;
                        *role_id = role.id.clone();
                    }
                })
                .or_insert((sim, role.id.clone(), role.target.clone()));
        }

        let mut ranked: Vec<(f32, String, RouteMember)> = best_by_member.into_values().collect();
        if ranked.is_empty() {
            return None;
        }
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        let (top_sim, role_id, target) = ranked[0].clone();
        let second_sim = ranked.get(1).map(|(s, _, _)| *s).unwrap_or(0.0);
        if top_sim < min_similarity || (ranked.len() > 1 && top_sim - second_sim < min_margin) {
            return None;
        }
        Some(SemanticMatch {
            target,
            similarity: top_sim,
            source: SemanticMatchSource::RolePrototype { role_id },
        })
    }

    /// Runs L2a (user feedback memory) first, then L2b (role prototypes, if enabled).
    pub fn resolve_hybrid_semantic(
        &self,
        group: &RouteGroup,
        text: &str,
        eligible: &[RouteMember],
        cfg: &SemanticRoutingConfig,
    ) -> Option<SemanticMatch> {
        if let Some(hit) = self.match_memory(
            &group.id,
            text,
            eligible,
            cfg.memory_min_similarity,
            cfg.memory_min_margin,
        ) {
            return Some(hit);
        }
        if cfg.enabled {
            return self.match_role_prototypes(
                group,
                text,
                eligible,
                cfg.role_min_similarity,
                cfg.role_min_margin,
            );
        }
        None
    }
}

fn atomic_write_json(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create semantic memory directory: {e}"))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, content)
        .map_err(|e| format!("failed to write semantic memory temp file: {e}"))?;
    std::fs::rename(&tmp, path).or_else(|_| {
        let _ = std::fs::remove_file(path);
        std::fs::rename(&tmp, path)
            .map_err(|e| format!("failed to commit semantic memory file: {e}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{RoleLocalEvidence, RouteNoMatch, RouteRoleConfig};

    fn member(id: &str) -> RouteMember {
        RouteMember {
            provider: "p".into(),
            id: id.into(),
        }
    }

    #[test]
    fn multilingual_hash_embedder_captures_chinese_and_english_similarity() {
        let embedder = MultilingualHashEmbedder::default();
        let a = embedder.embed("请帮我分析一下 PostgreSQL 慢查询和索引优化方案");
        let b = embedder.embed("PostgreSQL 索引优化与慢查询分析怎么处理");
        let c = embedder.embed("写一首关于春天的五言绝句");
        let sim_ab = cosine_similarity(&a, &b);
        let sim_ac = cosine_similarity(&a, &c);
        assert!(sim_ab > 0.55, "expected high similarity, got {sim_ab}");
        assert!(sim_ab > sim_ac + 0.4, "sim_ab={sim_ab}, sim_ac={sim_ac}");
    }

    #[test]
    fn feedback_memory_persists_matches_similar_prompts_and_respects_eligibility() {
        let dir = std::env::temp_dir().join(format!("rostercast_sem_test_{}", now_unix_ms()));
        let path = dir.join("semantic_memory.json");
        let router = SemanticRouter::new();
        router.attach_storage(path.clone()).unwrap();

        let saved = router
            .record_feedback(
                "work",
                "排查 Kubernetes Pod OOMKilled 内存泄漏问题",
                member("gpt"),
            )
            .unwrap();
        assert_eq!(router.list_entries().len(), 1);

        let reloaded = SemanticRouter::new();
        assert_eq!(reloaded.attach_storage(path.clone()).unwrap(), 1);
        let hit = reloaded
            .match_memory(
                "work",
                "Kubernetes Pod 出现 OOMKilled 内存泄漏怎么排查",
                &[member("gpt"), member("gemini")],
                0.52,
                0.06,
            )
            .expect("expected semantic memory hit");
        assert_eq!(hit.target, member("gpt"));
        assert!(matches!(hit.source, SemanticMatchSource::Memory { .. }));

        let blocked = reloaded.match_memory(
            "work",
            "Kubernetes Pod 出现 OOMKilled 内存泄漏怎么排查",
            &[member("gemini")],
            0.52,
            0.06,
        );
        assert!(blocked.is_none());

        assert!(reloaded.delete_entry(&saved.id).unwrap());
        assert!(reloaded.list_entries().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn role_prototype_matching_generalizes_from_description_and_examples() {
        let router = SemanticRouter::new();
        let group = RouteGroup {
            id: "work".into(),
            name: "Work".into(),
            description: String::new(),
            enabled: true,
            members: vec![member("gpt"), member("gemini")],
            hard_rules: vec![],
            roles: vec![
                RouteRoleConfig {
                    id: "quant".into(),
                    name: "量化回测与期权定价".into(),
                    description: Some("金融工程、期权希腊字母、波动率曲面、回测框架分析".into()),
                    target: member("gpt"),
                    fallback_members: vec![],
                    evidence: RoleLocalEvidence::default(),
                    positive_examples: vec![
                        "用 Black-Scholes 模型计算看涨期权 Delta 和 Gamma".into()
                    ],
                    negative_examples: vec![],
                },
                RouteRoleConfig {
                    id: "marketing".into(),
                    name: "品牌营销文案".into(),
                    description: Some("小红书种草文案、产品发布推文、广告标语润色".into()),
                    target: member("gemini"),
                    fallback_members: vec![],
                    evidence: RoleLocalEvidence::default(),
                    positive_examples: vec!["写一篇新款降噪耳机的小红书种草文案".into()],
                    negative_examples: vec![],
                },
            ],
            default_member: member("gemini"),
            default_fallbacks: vec![],
            allow_member_fallback: false,
            on_no_match: RouteNoMatch::Default,
            classifier: None,
        };

        let hit = router
            .match_role_prototypes(
                &group,
                "帮我算一下看涨期权的波动率曲面和 Delta 风险敞口",
                &[member("gpt"), member("gemini")],
                0.30,
                0.06,
            )
            .expect("expected role prototype match");
        assert_eq!(hit.target, member("gpt"));
        assert_eq!(
            hit.source,
            SemanticMatchSource::RolePrototype {
                role_id: "quant".into()
            }
        );
    }

    #[test]
    fn role_prototype_cache_reuses_vectors_and_invalidates_on_edit_or_embedder_swap() {
        use std::sync::atomic::AtomicUsize;

        struct CountingEmbedder {
            inner: MultilingualHashEmbedder,
            calls: Arc<AtomicUsize>,
        }
        impl SemanticEmbedder for CountingEmbedder {
            fn dim(&self) -> usize {
                self.inner.dim()
            }
            fn backend_name(&self) -> &'static str {
                "counting_hash"
            }
            fn embed(&self, text: &str) -> Vec<f32> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.inner.embed(text)
            }
        }

        let calls1 = Arc::new(AtomicUsize::new(0));
        let router = SemanticRouter::with_embedder(Arc::new(CountingEmbedder {
            inner: MultilingualHashEmbedder::default(),
            calls: Arc::clone(&calls1),
        }));

        let mut group = RouteGroup {
            id: "work".into(),
            name: "Work".into(),
            description: String::new(),
            enabled: true,
            members: vec![member("gpt"), member("gemini")],
            hard_rules: vec![],
            roles: vec![
                RouteRoleConfig {
                    id: "quant".into(),
                    name: "量化回测".into(),
                    description: Some("期权定价与波动率曲面".into()),
                    target: member("gpt"),
                    fallback_members: vec![],
                    evidence: RoleLocalEvidence::default(),
                    positive_examples: vec!["计算看涨期权 Delta 和 Gamma".into()],
                    negative_examples: vec!["小红书广告文案".into()],
                },
                RouteRoleConfig {
                    id: "marketing".into(),
                    name: "品牌营销".into(),
                    description: Some("小红书种草文案".into()),
                    target: member("gemini"),
                    fallback_members: vec![],
                    evidence: RoleLocalEvidence::default(),
                    positive_examples: vec!["写降噪耳机种草文案".into()],
                    negative_examples: vec![],
                },
            ],
            default_member: member("gemini"),
            default_fallbacks: vec![],
            allow_member_fallback: false,
            on_no_match: RouteNoMatch::Default,
            classifier: None,
        };
        let eligible = vec![member("gpt"), member("gemini")];

        // First call embeds: 1 query + 4 quant strings (name/desc/pos/neg) + 3 marketing strings = 8 calls.
        let hit1 = router
            .match_role_prototypes(
                &group,
                "计算看涨期权波动率曲面 Delta",
                &eligible,
                0.25,
                0.05,
            )
            .expect("first match");
        assert_eq!(hit1.target, member("gpt"));
        assert_eq!(calls1.load(Ordering::SeqCst), 8);

        // Second call with a different query must hit cache for ALL roles -> ONLY 1 query embed!
        let hit2 = router
            .match_role_prototypes(&group, "看涨期权 Gamma 波动率", &eligible, 0.25, 0.05)
            .expect("second match");
        assert_eq!(hit2.target, member("gpt"));
        assert_eq!(calls1.load(Ordering::SeqCst), 9);

        // Edit ONLY the marketing role -> only marketing (3 strings) + query (1) should be embedded!
        group.roles[1]
            .positive_examples
            .push("新品发布会推文润色".into());
        let _ = router.match_role_prototypes(&group, "期权定价 Delta", &eligible, 0.25, 0.05);
        assert_eq!(calls1.load(Ordering::SeqCst), 9 + 1 + 4);

        // Hot-swap embedder -> prototype cache must invalidate and re-embed with new embedder!
        let calls2 = Arc::new(AtomicUsize::new(0));
        router
            .set_embedder(Arc::new(CountingEmbedder {
                inner: MultilingualHashEmbedder::default(),
                calls: Arc::clone(&calls2),
            }))
            .unwrap();
        let hit3 = router
            .match_role_prototypes(
                &group,
                "计算看涨期权波动率曲面 Delta",
                &eligible,
                0.25,
                0.05,
            )
            .expect("post-swap match");
        assert_eq!(hit3.target, member("gpt"));
        assert_eq!(calls2.load(Ordering::SeqCst), 1 + 4 + 4);
        // Subsequent call on the new embedder hits cache again (only +1 query embed).
        let _ = router.match_role_prototypes(&group, "期权 Delta", &eligible, 0.25, 0.05);
        assert_eq!(calls2.load(Ordering::SeqCst), 1 + 4 + 4 + 1);
    }
}
