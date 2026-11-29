use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::{Protocol, Tier};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AffinityKey {
    ResponseId(String),
    EncryptedReasoningDigest(String),
    SignedThinkingDigest(String),
    RedactedThinkingDigest(String),
    ToolCallId(String),
}

impl AffinityKey {
    pub fn from_encrypted_reasoning(raw: &str) -> Self {
        Self::EncryptedReasoningDigest(sha256_hex(raw.as_bytes()))
    }

    pub fn from_thinking_signature(raw: &str) -> Self {
        Self::SignedThinkingDigest(sha256_hex(raw.as_bytes()))
    }

    pub fn from_redacted_thinking(raw: &str) -> Self {
        Self::RedactedThinkingDigest(sha256_hex(raw.as_bytes()))
    }

    pub fn is_opaque_upstream_state(&self) -> bool {
        !matches!(self, Self::ToolCallId(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AffinityTarget {
    pub protocol: Protocol,
    pub provider: String,
    pub model_id: String,
    pub tier: Tier,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AffinityLookup {
    Found(AffinityTarget),
    Expired,
    Missing,
}

struct Entry {
    target: AffinityTarget,
    recorded_at: Instant,
    generation: Option<u64>,
    seq: u64,
}

struct Inner {
    map: HashMap<AffinityKey, Entry>,
    order: VecDeque<(u64, AffinityKey)>,
    next_seq: u64,
    ttl: Duration,
    capacity: usize,
    next_generation: u64,
    active: Option<Arc<HashMap<AffinityTarget, u64>>>,
}

/// Bounded, TTL-expiring in-memory index mapping opaque upstream IDs/digests
/// and tool call IDs back to the `(provider, model_id)` that generated them.
/// Never stores raw prompt, reasoning, or response content.
pub struct AffinityStore {
    view: Option<Arc<HashMap<AffinityTarget, u64>>>,
    inner: Arc<Mutex<Inner>>,
}

impl AffinityStore {
    pub fn new(ttl: Duration, capacity: usize) -> Self {
        Self {
            view: None,
            inner: Arc::new(Mutex::new(Inner {
                map: HashMap::new(),
                order: VecDeque::new(),
                next_seq: 0,
                ttl,
                capacity: capacity.max(1),
                next_generation: 0,
                active: None,
            })),
        }
    }

    /// Advance the active configuration while old HTTP requests still hold
    /// their original view. Only compatible targets share an old generation;
    /// replaced targets cannot repopulate bindings from an in-flight stream.
    pub(crate) fn reconfigure(
        &self,
        ttl: Duration,
        capacity: usize,
        targets: impl IntoIterator<Item = AffinityTarget>,
        compatible: impl Fn(&AffinityTarget) -> bool,
    ) -> Self {
        let mut inner = self.inner.lock().expect("affinity mutex poisoned");
        let mut next = HashMap::new();
        for target in targets {
            let old = inner
                .active
                .as_ref()
                .and_then(|map| map.get(&target))
                .copied();
            let generation = match old.filter(|_| compatible(&target)) {
                Some(old) => old,
                None => {
                    inner.next_generation += 1;
                    inner.next_generation
                }
            };
            next.insert(target, generation);
        }
        let now = Instant::now();
        inner.map.retain(|_, entry| {
            now.duration_since(entry.recorded_at) < ttl
                && next
                    .get(&entry.target)
                    .is_some_and(|id| Some(*id) == entry.generation)
        });
        inner.ttl = ttl;
        inner.capacity = capacity.max(1);
        let Inner { map, order, .. } = &mut *inner;
        order.retain(|(seq, key)| map.get(key).is_some_and(|entry| entry.seq == *seq));
        while inner.map.len() > inner.capacity {
            if let Some((_, key)) = inner.order.pop_front() {
                inner.map.remove(&key);
            }
        }
        let view = Arc::new(next);
        inner.active = Some(view.clone());
        Self {
            view: Some(view),
            inner: Arc::clone(&self.inner),
        }
    }

    pub fn record(&self, key: AffinityKey, target: AffinityTarget) {
        let now = Instant::now();
        let mut inner = self.inner.lock().expect("affinity mutex poisoned");
        let generation = match (&inner.active, &self.view) {
            (None, None) => None,
            (Some(active), Some(view))
                if view
                    .get(&target)
                    .is_some_and(|id| active.get(&target) == Some(id)) =>
            {
                view.get(&target).copied()
            }
            _ => return,
        };

        // Evict expired entries lazily from the front of the queue.
        while let Some((seq, front_key)) = inner.order.front().cloned() {
            let should_pop = match inner.map.get(&front_key) {
                Some(entry) => {
                    entry.seq != seq || now.duration_since(entry.recorded_at) >= inner.ttl
                }
                None => true,
            };
            if should_pop {
                inner.order.pop_front();
                if let Some(entry) = inner.map.get(&front_key) {
                    if entry.seq == seq && now.duration_since(entry.recorded_at) >= inner.ttl {
                        inner.map.remove(&front_key);
                    }
                }
            } else {
                break;
            }
        }

        // Enforce capacity bound before inserting a new key.
        if !inner.map.contains_key(&key) {
            while inner.map.len() >= inner.capacity {
                if let Some((seq, old_key)) = inner.order.pop_front() {
                    if let Some(entry) = inner.map.get(&old_key) {
                        if entry.seq == seq {
                            inner.map.remove(&old_key);
                        }
                    }
                } else {
                    break;
                }
            }
        }

        inner.next_seq += 1;
        let seq = inner.next_seq;
        inner.map.insert(
            key.clone(),
            Entry {
                target,
                recorded_at: now,
                generation,
                seq,
            },
        );
        inner.order.push_back((seq, key));
        // Updates to a hot key must not accumulate stale queue entries forever.
        if inner.order.len() > inner.capacity.saturating_mul(2) {
            let Inner { map, order, .. } = &mut *inner;
            order.retain(|(seq, key)| map.get(key).is_some_and(|entry| entry.seq == *seq));
        }
    }

    pub fn lookup(&self, key: &AffinityKey) -> AffinityLookup {
        let now = Instant::now();
        let mut inner = self.inner.lock().expect("affinity mutex poisoned");
        match inner.map.get(key) {
            Some(entry)
                if self
                    .view
                    .as_ref()
                    .and_then(|map| map.get(&entry.target))
                    .copied()
                    != entry.generation =>
            {
                AffinityLookup::Missing
            }
            Some(entry) if now.duration_since(entry.recorded_at) < inner.ttl => {
                AffinityLookup::Found(entry.target.clone())
            }
            Some(_) => {
                inner.map.remove(key);
                AffinityLookup::Expired
            }
            None => AffinityLookup::Missing,
        }
    }

    /// Raw entry count; expired entries are reclaimed lazily by `record()`, so
    /// this stays O(1) when it is polled from status endpoints (P1-13).
    pub fn len(&self) -> usize {
        let inner = self.inner.lock().expect("affinity mutex poisoned");
        inner.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// SHA-256 digest in lowercase hex so encrypted/signed blobs are never stored
/// verbatim in memory. Backed by the audited `sha2` crate.
pub fn sha256_hex(input: &[u8]) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(input);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_standard_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn capacity_evicts_oldest() {
        let store = AffinityStore::new(Duration::from_secs(60), 2);
        let t = AffinityTarget {
            protocol: Protocol::Responses,
            provider: "p1".into(),
            model_id: "m1".into(),
            tier: Tier::Flash,
        };
        store.record(AffinityKey::ResponseId("r1".into()), t.clone());
        store.record(AffinityKey::ResponseId("r2".into()), t.clone());
        store.record(AffinityKey::ResponseId("r3".into()), t.clone());

        assert_eq!(
            store.lookup(&AffinityKey::ResponseId("r1".into())),
            AffinityLookup::Missing
        );
        assert!(matches!(
            store.lookup(&AffinityKey::ResponseId("r2".into())),
            AffinityLookup::Found(_)
        ));
        assert!(matches!(
            store.lookup(&AffinityKey::ResponseId("r3".into())),
            AffinityLookup::Found(_)
        ));
    }

    #[test]
    fn ttl_expires_entries() {
        let store = AffinityStore::new(Duration::from_millis(10), 10);
        let t = AffinityTarget {
            protocol: Protocol::Messages,
            provider: "p1".into(),
            model_id: "m1".into(),
            tier: Tier::Flagship,
        };
        store.record(AffinityKey::ToolCallId("c1".into()), t);
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(
            store.lookup(&AffinityKey::ToolCallId("c1".into())),
            AffinityLookup::Expired
        );
    }
}
