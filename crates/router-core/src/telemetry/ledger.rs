//! Persistent daily savings & first-token speedup ledger.
//!
//! Stores strictly aggregated counters in 30-minute UTC slots (`savings_ledger.json`)
//! with 31-day retention so any local timezone (including half-hour offsets) can render
//! accurate 7-day calendar rollups without external date/time crates or raw prompt data.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::config::Tier;

use super::{now_unix_ms, round_usd, CostStatus, MetricsSummary, RequestTelemetry};

/// 30-minute time slot width in milliseconds (supports half-hour timezones cleanly).
pub const LEDGER_SLOT_MS: u64 = 1_800_000;
/// Retain up to 31 days of 30-minute slots on disk.
const RETENTION_DAYS: u64 = 31;
const RETENTION_SLOTS: u64 = RETENTION_DAYS * 48;
const LEDGER_SCHEMA_VERSION: u32 = 1;
const MIN_TZ_OFFSET_MINUTES: i32 = -720;
const MAX_TZ_OFFSET_MINUTES: i32 = 840;

static LEDGER_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Aggregate counters for a time bucket (30-min slot, single local day, or session).
/// Contains zero prompts, model names, provider names, request IDs, or secrets.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LedgerBucket {
    #[serde(default)]
    pub total_requests: u64,
    #[serde(default)]
    pub completed_requests: u64,
    #[serde(default)]
    pub failed_requests: u64,
    #[serde(default)]
    pub rejected_requests: u64,
    #[serde(default)]
    pub cancelled_requests: u64,
    #[serde(default)]
    pub flash_requests: u64,
    #[serde(default)]
    pub flagship_requests: u64,
    #[serde(default)]
    pub total_input_tokens: u64,
    #[serde(default)]
    pub total_output_tokens: u64,
    #[serde(default)]
    pub total_cache_read_tokens: u64,
    #[serde(default)]
    pub total_cache_creation_tokens: u64,
    #[serde(default)]
    pub flash_tokens: u64,
    #[serde(default)]
    pub flagship_tokens: u64,
    #[serde(default)]
    pub unknown_usage_requests: u64,
    #[serde(default)]
    pub no_pricing_requests: u64,
    #[serde(default)]
    pub estimated_only_requests: u64,
    #[serde(default)]
    pub partial_baseline_unknowns: u64,
    #[serde(default)]
    pub total_actual_cost_usd: f64,
    #[serde(default)]
    pub total_estimated_cost_usd: f64,
    #[serde(default)]
    pub comparable_requests: u64,
    #[serde(default)]
    pub comparable_actual_cost_usd: f64,
    #[serde(default)]
    pub baseline_flagship_cost_usd: f64,
    #[serde(default)]
    pub flash_ttft_sum_ms: u64,
    #[serde(default)]
    pub flash_ttft_count: u64,
    #[serde(default)]
    pub flagship_ttft_sum_ms: u64,
    #[serde(default)]
    pub flagship_ttft_count: u64,
    #[serde(default)]
    pub flash_duration_sum_ms: u64,
    #[serde(default)]
    pub flash_duration_count: u64,
    #[serde(default)]
    pub flagship_duration_sum_ms: u64,
    #[serde(default)]
    pub flagship_duration_count: u64,
}

impl LedgerBucket {
    pub fn record(&mut self, item: &RequestTelemetry) {
        self.total_requests = self.total_requests.saturating_add(1);
        let is_completed = item.status == "completed";
        match item.status.as_str() {
            "completed" => self.completed_requests = self.completed_requests.saturating_add(1),
            "rejected" => self.rejected_requests = self.rejected_requests.saturating_add(1),
            "cancelled" => self.cancelled_requests = self.cancelled_requests.saturating_add(1),
            _ => self.failed_requests = self.failed_requests.saturating_add(1),
        }

        let input_tokens = item.usage.input_tokens.unwrap_or(0);
        let output_tokens = item.usage.output_tokens.unwrap_or(0);
        let cache_read_tokens = item.usage.cache_read_input_tokens.unwrap_or(0);
        let cache_creation_tokens = item.usage.cache_creation_input_tokens.unwrap_or(0);
        let req_tokens = input_tokens.saturating_add(output_tokens);
        self.total_input_tokens = self.total_input_tokens.saturating_add(input_tokens);
        self.total_output_tokens = self.total_output_tokens.saturating_add(output_tokens);
        self.total_cache_read_tokens = self
            .total_cache_read_tokens
            .saturating_add(cache_read_tokens);
        self.total_cache_creation_tokens = self
            .total_cache_creation_tokens
            .saturating_add(cache_creation_tokens);

        match item.target_tier {
            Some(Tier::Flash) => {
                self.flash_requests = self.flash_requests.saturating_add(1);
                self.flash_tokens = self.flash_tokens.saturating_add(req_tokens);
                if is_completed {
                    if let Some(ttft) = item.ttft_ms {
                        self.flash_ttft_sum_ms = self.flash_ttft_sum_ms.saturating_add(ttft);
                        self.flash_ttft_count = self.flash_ttft_count.saturating_add(1);
                    }
                    self.flash_duration_sum_ms =
                        self.flash_duration_sum_ms.saturating_add(item.duration_ms);
                    self.flash_duration_count = self.flash_duration_count.saturating_add(1);
                }
            }
            Some(Tier::Flagship) => {
                self.flagship_requests = self.flagship_requests.saturating_add(1);
                self.flagship_tokens = self.flagship_tokens.saturating_add(req_tokens);
                if is_completed {
                    if let Some(ttft) = item.ttft_ms {
                        self.flagship_ttft_sum_ms = self.flagship_ttft_sum_ms.saturating_add(ttft);
                        self.flagship_ttft_count = self.flagship_ttft_count.saturating_add(1);
                    }
                    self.flagship_duration_sum_ms = self
                        .flagship_duration_sum_ms
                        .saturating_add(item.duration_ms);
                    self.flagship_duration_count = self.flagship_duration_count.saturating_add(1);
                }
            }
            None => {}
        }

        match item.cost_status {
            CostStatus::UnknownUsage => {
                if is_completed {
                    self.unknown_usage_requests = self.unknown_usage_requests.saturating_add(1);
                }
            }
            CostStatus::NoPricing => {
                if is_completed {
                    self.no_pricing_requests = self.no_pricing_requests.saturating_add(1);
                }
            }
            CostStatus::EstimatedOnly => {
                if item.actual_cost_usd.is_some() || is_completed {
                    self.estimated_only_requests = self.estimated_only_requests.saturating_add(1);
                }
            }
            CostStatus::Reconciled => {}
        }

        if let Some(est) = item.estimated_cost_usd.filter(|v| v.is_finite()) {
            self.total_estimated_cost_usd = round_usd(self.total_estimated_cost_usd + est);
        }
        if let Some(act) = item.actual_cost_usd.filter(|v| v.is_finite()) {
            self.total_actual_cost_usd = round_usd(self.total_actual_cost_usd + act);
            if let Some(base) = item.baseline_flagship_cost_usd.filter(|v| v.is_finite()) {
                self.comparable_requests = self.comparable_requests.saturating_add(1);
                self.comparable_actual_cost_usd = round_usd(self.comparable_actual_cost_usd + act);
                self.baseline_flagship_cost_usd = round_usd(self.baseline_flagship_cost_usd + base);
            } else if is_completed {
                self.partial_baseline_unknowns = self.partial_baseline_unknowns.saturating_add(1);
            }
        } else if is_completed {
            self.partial_baseline_unknowns = self.partial_baseline_unknowns.saturating_add(1);
        }
    }

    pub fn merge(&mut self, other: &Self) {
        self.total_requests = self.total_requests.saturating_add(other.total_requests);
        self.completed_requests = self
            .completed_requests
            .saturating_add(other.completed_requests);
        self.failed_requests = self.failed_requests.saturating_add(other.failed_requests);
        self.rejected_requests = self
            .rejected_requests
            .saturating_add(other.rejected_requests);
        self.cancelled_requests = self
            .cancelled_requests
            .saturating_add(other.cancelled_requests);
        self.flash_requests = self.flash_requests.saturating_add(other.flash_requests);
        self.flagship_requests = self
            .flagship_requests
            .saturating_add(other.flagship_requests);
        self.total_input_tokens = self
            .total_input_tokens
            .saturating_add(other.total_input_tokens);
        self.total_output_tokens = self
            .total_output_tokens
            .saturating_add(other.total_output_tokens);
        self.total_cache_read_tokens = self
            .total_cache_read_tokens
            .saturating_add(other.total_cache_read_tokens);
        self.total_cache_creation_tokens = self
            .total_cache_creation_tokens
            .saturating_add(other.total_cache_creation_tokens);
        self.flash_tokens = self.flash_tokens.saturating_add(other.flash_tokens);
        self.flagship_tokens = self.flagship_tokens.saturating_add(other.flagship_tokens);
        self.unknown_usage_requests = self
            .unknown_usage_requests
            .saturating_add(other.unknown_usage_requests);
        self.no_pricing_requests = self
            .no_pricing_requests
            .saturating_add(other.no_pricing_requests);
        self.estimated_only_requests = self
            .estimated_only_requests
            .saturating_add(other.estimated_only_requests);
        self.partial_baseline_unknowns = self
            .partial_baseline_unknowns
            .saturating_add(other.partial_baseline_unknowns);
        self.total_actual_cost_usd =
            round_usd(self.total_actual_cost_usd + other.total_actual_cost_usd);
        self.total_estimated_cost_usd =
            round_usd(self.total_estimated_cost_usd + other.total_estimated_cost_usd);
        self.comparable_requests = self
            .comparable_requests
            .saturating_add(other.comparable_requests);
        self.comparable_actual_cost_usd =
            round_usd(self.comparable_actual_cost_usd + other.comparable_actual_cost_usd);
        self.baseline_flagship_cost_usd =
            round_usd(self.baseline_flagship_cost_usd + other.baseline_flagship_cost_usd);
        self.flash_ttft_sum_ms = self
            .flash_ttft_sum_ms
            .saturating_add(other.flash_ttft_sum_ms);
        self.flash_ttft_count = self.flash_ttft_count.saturating_add(other.flash_ttft_count);
        self.flagship_ttft_sum_ms = self
            .flagship_ttft_sum_ms
            .saturating_add(other.flagship_ttft_sum_ms);
        self.flagship_ttft_count = self
            .flagship_ttft_count
            .saturating_add(other.flagship_ttft_count);
        self.flash_duration_sum_ms = self
            .flash_duration_sum_ms
            .saturating_add(other.flash_duration_sum_ms);
        self.flash_duration_count = self
            .flash_duration_count
            .saturating_add(other.flash_duration_count);
        self.flagship_duration_sum_ms = self
            .flagship_duration_sum_ms
            .saturating_add(other.flagship_duration_sum_ms);
        self.flagship_duration_count = self
            .flagship_duration_count
            .saturating_add(other.flagship_duration_count);
    }

    pub fn to_metrics_summary(&self) -> MetricsSummary {
        let savings = round_usd(self.baseline_flagship_cost_usd - self.comparable_actual_cost_usd);
        let savings_pct = if self.baseline_flagship_cost_usd > 0.0 {
            Some(((savings / self.baseline_flagship_cost_usd) * 10_000.0).round() / 100.0)
        } else {
            None
        };
        let flash_avg_ttft_ms =
            (self.flash_ttft_count > 0).then(|| self.flash_ttft_sum_ms / self.flash_ttft_count);
        let flagship_avg_ttft_ms = (self.flagship_ttft_count > 0)
            .then(|| self.flagship_ttft_sum_ms / self.flagship_ttft_count);
        let ttft_saved_per_flash_ms = match (flash_avg_ttft_ms, flagship_avg_ttft_ms) {
            (Some(fl), Some(fg)) => Some(fg as i64 - fl as i64),
            _ => None,
        };
        let ttft_speedup_ratio = match (flash_avg_ttft_ms, flagship_avg_ttft_ms) {
            (Some(fl), Some(fg)) if fl > 0 && fg > 0 => {
                Some((((fg as f64) / (fl as f64)) * 100.0).round() / 100.0)
            }
            _ => None,
        };
        let estimated_total_ttft_saved_ms = match ttft_saved_per_flash_ms {
            Some(saved) if saved > 0 && self.flash_ttft_count > 0 => {
                Some((saved as u64).saturating_mul(self.flash_ttft_count))
            }
            _ => None,
        };
        let flash_avg_duration_ms = (self.flash_duration_count > 0)
            .then(|| self.flash_duration_sum_ms / self.flash_duration_count);
        let flagship_avg_duration_ms = (self.flagship_duration_count > 0)
            .then(|| self.flagship_duration_sum_ms / self.flagship_duration_count);

        MetricsSummary {
            total_requests: self.total_requests,
            completed_requests: self.completed_requests,
            failed_requests: self.failed_requests,
            rejected_requests: self.rejected_requests,
            cancelled_requests: self.cancelled_requests,
            flash_requests: self.flash_requests,
            flagship_requests: self.flagship_requests,
            total_input_tokens: self.total_input_tokens,
            total_output_tokens: self.total_output_tokens,
            total_cache_read_tokens: self.total_cache_read_tokens,
            total_cache_creation_tokens: self.total_cache_creation_tokens,
            flash_tokens: self.flash_tokens,
            flagship_tokens: self.flagship_tokens,
            unknown_usage_requests: self.unknown_usage_requests,
            no_pricing_requests: self.no_pricing_requests,
            estimated_only_requests: self.estimated_only_requests,
            total_actual_cost_usd: self.total_actual_cost_usd,
            total_estimated_cost_usd: self.total_estimated_cost_usd,
            comparable_requests: self.comparable_requests,
            comparable_actual_cost_usd: self.comparable_actual_cost_usd,
            baseline_flagship_cost_usd: self.baseline_flagship_cost_usd,
            estimated_savings_usd: savings,
            estimated_savings_pct: savings_pct,
            cost_has_unknowns: self.unknown_usage_requests > 0
                || self.no_pricing_requests > 0
                || self.partial_baseline_unknowns > 0,
            flash_avg_ttft_ms,
            flagship_avg_ttft_ms,
            flash_ttft_samples: self.flash_ttft_count,
            flagship_ttft_samples: self.flagship_ttft_count,
            ttft_saved_per_flash_ms,
            ttft_speedup_ratio,
            estimated_total_ttft_saved_ms,
            flash_avg_duration_ms,
            flagship_avg_duration_ms,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyLedgerEntry {
    /// Local calendar date `"YYYY-MM-DD"`.
    pub date: String,
    /// Short display label `"MM-DD"`.
    pub label: String,
    pub total_requests: u64,
    pub completed_requests: u64,
    pub flash_requests: u64,
    pub flagship_requests: u64,
    pub flash_tokens: u64,
    pub flagship_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_creation_tokens: u64,
    pub comparable_requests: u64,
    pub estimated_only_requests: u64,
    pub comparable_actual_cost_usd: f64,
    pub baseline_flagship_cost_usd: f64,
    pub estimated_savings_usd: f64,
    pub estimated_savings_pct: Option<f64>,
    pub flash_avg_ttft_ms: Option<u64>,
    pub flagship_avg_ttft_ms: Option<u64>,
    pub ttft_saved_per_flash_ms: Option<i64>,
    pub estimated_total_ttft_saved_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavingsLedgerSnapshot {
    pub window_days: usize,
    pub persisted: bool,
    pub recording_enabled: bool,
    pub active_days: usize,
    pub totals: MetricsSummary,
    /// Chronological oldest -> newest (exact length `window_days`, zero-filled for idle days).
    pub daily: Vec<DailyLedgerEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedLedgerFile {
    version: u32,
    slots: BTreeMap<u64, LedgerBucket>,
}

/// Persistent rolling savings & TTFT speedup ledger attached to `TelemetryHub`.
pub struct SavingsLedger {
    slots: Mutex<BTreeMap<u64, LedgerBucket>>,
    /// Serializes disk writes and guards the attached file path.
    /// Lock ordering: ALWAYS acquire `persist_path` before `slots` when both are needed.
    persist_path: Mutex<Option<PathBuf>>,
    recording_enabled: AtomicBool,
}

impl Default for SavingsLedger {
    fn default() -> Self {
        Self::new()
    }
}

impl SavingsLedger {
    pub fn new() -> Self {
        Self {
            slots: Mutex::new(BTreeMap::new()),
            persist_path: Mutex::new(None),
            recording_enabled: AtomicBool::new(true),
        }
    }

    pub fn set_recording_enabled(&self, enabled: bool) {
        self.recording_enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn is_recording_enabled(&self) -> bool {
        self.recording_enabled.load(Ordering::Relaxed)
    }

    /// Loads existing persisted ledger slots (if present) and attaches `path` for future atomic saves.
    /// Does not overwrite a corrupt file on load error.
    pub fn attach_storage(&self, path: PathBuf) -> Result<usize, String> {
        let mut persist_guard = self
            .persist_path
            .lock()
            .expect("ledger persist mutex poisoned");
        let loaded_slots = if path.exists() {
            let raw = std::fs::read_to_string(&path)
                .map_err(|e| format!("failed to read savings ledger file: {e}"))?;
            let parsed: PersistedLedgerFile = serde_json::from_str(&raw)
                .map_err(|e| format!("failed to parse savings ledger file: {e}"))?;
            parsed.slots
        } else {
            BTreeMap::new()
        };

        let mut slots = self.slots.lock().expect("ledger slots mutex poisoned");
        for (slot_id, bucket) in loaded_slots {
            slots
                .entry(slot_id)
                .and_modify(|existing| existing.merge(&bucket))
                .or_insert(bucket);
        }
        prune_slots(&mut slots);
        let count = slots.len();
        *persist_guard = Some(path);
        Ok(count)
    }

    /// Records a finished request telemetry entry into the current 30-min slot and persists atomically.
    pub fn record(&self, item: &RequestTelemetry) {
        if !self.recording_enabled.load(Ordering::Relaxed) {
            return;
        }
        let slot_id = item.timestamp_ms / LEDGER_SLOT_MS;
        {
            let mut slots = self.slots.lock().expect("ledger slots mutex poisoned");
            slots.entry(slot_id).or_default().record(item);
            prune_slots(&mut slots);
        }
        if let Err(err) = self.persist_now() {
            tracing::warn!(error = %err, "持久化省钱与提速账本失败");
        }
    }

    /// Clears all stored ledger buckets and persists the empty state if attached.
    pub fn reset(&self) -> Result<(), String> {
        let persist_guard = self
            .persist_path
            .lock()
            .expect("ledger persist mutex poisoned");
        {
            let mut slots = self.slots.lock().expect("ledger slots mutex poisoned");
            slots.clear();
        }
        if let Some(path) = persist_guard.as_ref() {
            let payload = PersistedLedgerFile {
                version: LEDGER_SCHEMA_VERSION,
                slots: BTreeMap::new(),
            };
            let bytes = serde_json::to_vec_pretty(&payload)
                .map_err(|e| format!("failed to serialize empty savings ledger: {e}"))?;
            atomic_write_json(path, &bytes)?;
        }
        Ok(())
    }

    pub fn snapshot(&self, window_days: usize, utc_offset_minutes: i32) -> SavingsLedgerSnapshot {
        self.snapshot_at(window_days, utc_offset_minutes, now_unix_ms())
    }

    pub fn snapshot_at(
        &self,
        window_days: usize,
        utc_offset_minutes: i32,
        now_ms: u64,
    ) -> SavingsLedgerSnapshot {
        let days = window_days.clamp(1, RETENTION_DAYS as usize);
        let offset_mins = utc_offset_minutes.clamp(MIN_TZ_OFFSET_MINUTES, MAX_TZ_OFFSET_MINUTES);
        let offset_ms = i128::from(offset_mins) * 60_000;
        let today_day = (i128::from(now_ms) + offset_ms).div_euclid(86_400_000) as i64;
        let start_day = today_day - (days as i64 - 1);

        let persisted = self
            .persist_path
            .lock()
            .expect("ledger persist mutex poisoned")
            .is_some();
        let recording_enabled = self.recording_enabled.load(Ordering::Relaxed);

        let mut day_buckets: Vec<LedgerBucket> = vec![LedgerBucket::default(); days];
        {
            let slots = self.slots.lock().expect("ledger slots mutex poisoned");
            for (&slot_id, bucket) in slots.iter() {
                let slot_ms = i128::from(slot_id) * i128::from(LEDGER_SLOT_MS);
                let local_day = (slot_ms + offset_ms).div_euclid(86_400_000) as i64;
                if local_day >= start_day && local_day <= today_day {
                    let idx = (local_day - start_day) as usize;
                    day_buckets[idx].merge(bucket);
                }
            }
        }

        let mut window_total = LedgerBucket::default();
        let mut active_days = 0usize;
        let mut daily = Vec::with_capacity(days);
        for (i, bucket) in day_buckets.into_iter().enumerate() {
            if bucket.total_requests > 0 {
                active_days += 1;
            }
            window_total.merge(&bucket);
            let day_num = start_day + i as i64;
            let (year, month, day) = civil_from_days(day_num);
            let summary = bucket.to_metrics_summary();
            daily.push(DailyLedgerEntry {
                date: format!("{year:04}-{month:02}-{day:02}"),
                label: format!("{month:02}-{day:02}"),
                total_requests: summary.total_requests,
                completed_requests: summary.completed_requests,
                flash_requests: summary.flash_requests,
                flagship_requests: summary.flagship_requests,
                flash_tokens: summary.flash_tokens,
                flagship_tokens: summary.flagship_tokens,
                cache_read_tokens: summary.total_cache_read_tokens,
                cache_creation_tokens: summary.total_cache_creation_tokens,
                comparable_requests: summary.comparable_requests,
                estimated_only_requests: summary.estimated_only_requests,
                comparable_actual_cost_usd: summary.comparable_actual_cost_usd,
                baseline_flagship_cost_usd: summary.baseline_flagship_cost_usd,
                estimated_savings_usd: summary.estimated_savings_usd,
                estimated_savings_pct: summary.estimated_savings_pct,
                flash_avg_ttft_ms: summary.flash_avg_ttft_ms,
                flagship_avg_ttft_ms: summary.flagship_avg_ttft_ms,
                ttft_saved_per_flash_ms: summary.ttft_saved_per_flash_ms,
                estimated_total_ttft_saved_ms: summary.estimated_total_ttft_saved_ms,
            });
        }

        SavingsLedgerSnapshot {
            window_days: days,
            persisted,
            recording_enabled,
            active_days,
            totals: window_total.to_metrics_summary(),
            daily,
        }
    }

    fn persist_now(&self) -> Result<(), String> {
        let persist_guard = self
            .persist_path
            .lock()
            .expect("ledger persist mutex poisoned");
        let Some(path) = persist_guard.as_ref() else {
            return Ok(());
        };
        let snapshot = {
            let slots = self.slots.lock().expect("ledger slots mutex poisoned");
            PersistedLedgerFile {
                version: LEDGER_SCHEMA_VERSION,
                slots: slots.clone(),
            }
        };
        let bytes = serde_json::to_vec_pretty(&snapshot)
            .map_err(|e| format!("failed to serialize savings ledger: {e}"))?;
        atomic_write_json(path, &bytes)
    }
}

fn prune_slots(slots: &mut BTreeMap<u64, LedgerBucket>) {
    let Some(&max_slot) = slots.keys().next_back() else {
        return;
    };
    let cutoff = max_slot.saturating_sub(RETENTION_SLOTS);
    slots.retain(|&slot, _| slot >= cutoff);
}

/// Howard Hinnant's civil-from-days algorithm: converts days since 1970-01-01 to `(year, month, day)`.
pub(crate) fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    (y as i32, m as u32, d as u32)
}

fn atomic_write_json(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create ledger directory: {e}"))?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("savings_ledger.json");
    let seq = LEDGER_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(content)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("failed to write ledger temp file: {err}"));
    }
    std::fs::rename(&tmp, path).or_else(|_| {
        let _ = std::fs::remove_file(path);
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("failed to commit ledger file: {e}")
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ModelAlias, Protocol};
    use crate::telemetry::UsageStats;

    #[allow(clippy::too_many_arguments)]
    fn sample_req(
        id: &str,
        timestamp_ms: u64,
        tier: Tier,
        ttft_ms: Option<u64>,
        duration_ms: u64,
        actual_cost: Option<f64>,
        baseline_cost: Option<f64>,
        cost_status: CostStatus,
    ) -> RequestTelemetry {
        RequestTelemetry {
            audit: Default::default(),
            request_id: id.into(),
            timestamp_ms,
            protocol: Protocol::Responses,
            requested_model: "auto".into(),
            route_group: None,
            matched_rule: None,
            alias: ModelAlias::Auto,
            target_tier: Some(tier),
            actual_model: Some(match tier {
                Tier::Flash => "flash-1".into(),
                Tier::Flagship => "flagship-1".into(),
            }),
            provider: Some("p1".into()),
            reason_code: "narrow_task".into(),
            attempts: 1,
            ttft_ms,
            duration_ms,
            status: "completed".into(),
            error_code: None,
            usage: UsageStats {
                input_tokens: Some(1000),
                output_tokens: Some(500),
                ..Default::default()
            },
            estimated_cost_usd: actual_cost,
            actual_cost_usd: actual_cost,
            baseline_flagship_cost_usd: baseline_cost,
            cost_status,
        }
    }

    #[test]
    fn civil_from_days_matches_known_dates_including_leap_day() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
        assert_eq!(civil_from_days(19_783), (2024, 3, 1));
        // 2026-12-02: 2024-03-01 (19783) + 306 (rest of 2024) + 365 (2025) + 335 (2026 Jan..Dec 1) = 20789
        assert_eq!(civil_from_days(20_789), (2026, 12, 2));
    }

    #[test]
    fn ledger_persists_aggregates_across_restart_and_computes_ttft_speedup() {
        let nonce = now_unix_ms();
        let dir = std::env::temp_dir().join(format!("mr_ledger_{}_{nonce}", std::process::id()));
        let path = dir.join("savings_ledger.json");

        // 2026-12-02T04:00:00Z -> 2026-12-02 12:00 UTC+8
        let day_now_ms: u64 = 20_789 * 86_400_000 + 4 * 3_600_000;
        let two_days_ago_ms = day_now_ms - 2 * 86_400_000;

        {
            let ledger = SavingsLedger::new();
            ledger.attach_storage(path.clone()).expect("attach");
            ledger.record(&sample_req(
                "r1",
                two_days_ago_ms,
                Tier::Flash,
                Some(400),
                1200,
                Some(0.001),
                Some(0.011),
                CostStatus::Reconciled,
            ));
            ledger.record(&sample_req(
                "r2",
                day_now_ms,
                Tier::Flash,
                Some(600),
                1400,
                Some(0.002),
                Some(0.012),
                CostStatus::EstimatedOnly,
            ));
            ledger.record(&sample_req(
                "r3",
                day_now_ms,
                Tier::Flagship,
                Some(2000),
                5000,
                Some(0.020),
                Some(0.020),
                CostStatus::Reconciled,
            ));
        }

        // Reload in a fresh instance (simulates app restart)
        let reloaded = SavingsLedger::new();
        let slot_count = reloaded.attach_storage(path.clone()).expect("reload");
        assert_eq!(slot_count, 2);

        let snap = reloaded.snapshot_at(7, 480, day_now_ms);
        assert!(snap.persisted);
        assert_eq!(snap.window_days, 7);
        assert_eq!(snap.active_days, 2);
        assert_eq!(snap.daily.len(), 7);
        assert_eq!(snap.daily[4].date, "2026-11-30");
        assert_eq!(snap.daily[4].total_requests, 1);
        assert_eq!(snap.daily[6].date, "2026-12-02");
        assert_eq!(snap.daily[6].total_requests, 2);

        assert_eq!(snap.totals.total_requests, 3);
        assert_eq!(snap.totals.flash_requests, 2);
        assert_eq!(snap.totals.flagship_requests, 1);
        assert_eq!(snap.totals.estimated_only_requests, 1);
        assert!((snap.totals.estimated_savings_usd - 0.020).abs() < 1e-9);
        // Flash avg TTFT = (400 + 600)/2 = 500ms; Flagship avg = 2000ms -> 4.0x, saved 1500ms/req, 3000ms total
        assert_eq!(snap.totals.flash_avg_ttft_ms, Some(500));
        assert_eq!(snap.totals.flagship_avg_ttft_ms, Some(2000));
        assert_eq!(snap.totals.ttft_saved_per_flash_ms, Some(1500));
        assert_eq!(snap.totals.ttft_speedup_ratio, Some(4.0));
        assert_eq!(snap.totals.estimated_total_ttft_saved_ms, Some(3000));

        // Reset clears disk too
        reloaded.reset().expect("reset");
        let after_reset = SavingsLedger::new();
        assert_eq!(after_reset.attach_storage(path.clone()).unwrap(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ledger_respects_local_timezone_midnight_and_recording_pause() {
        let ledger = SavingsLedger::new();
        // 2026-12-01 16:30 UTC == 2026-12-02 00:30 UTC+8
        let ts_ms: u64 = 20_788 * 86_400_000 + 16 * 3_600_000 + 30 * 60_000;
        ledger.record(&sample_req(
            "tz-1",
            ts_ms,
            Tier::Flash,
            Some(300),
            900,
            Some(0.001),
            Some(0.005),
            CostStatus::Reconciled,
        ));

        // Pausing recording (e.g. Offline Demo Mode) must not record into ledger
        ledger.set_recording_enabled(false);
        ledger.record(&sample_req(
            "mock-ignored",
            ts_ms,
            Tier::Flagship,
            Some(100),
            200,
            Some(0.01),
            Some(0.01),
            CostStatus::Reconciled,
        ));
        ledger.set_recording_enabled(true);

        let snap_utc8 = ledger.snapshot_at(7, 480, ts_ms);
        assert_eq!(snap_utc8.daily.last().unwrap().date, "2026-12-02");
        assert_eq!(snap_utc8.daily.last().unwrap().total_requests, 1);
        assert_eq!(snap_utc8.totals.total_requests, 1);

        let snap_utc = ledger.snapshot_at(7, 0, ts_ms);
        assert_eq!(snap_utc.daily.last().unwrap().date, "2026-12-01");
        assert_eq!(snap_utc.daily.last().unwrap().total_requests, 1);
    }
}
