//! Maps (backend, client network ID) to the client's UDP address for relay.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
struct Entry {
    addr: SocketAddr,
    seen: Instant,
}

/// Bounded, expiring client routing table.
#[derive(Debug)]
pub struct ClientTable {
    ttl: Duration,
    capacity: usize,
    entries: Mutex<HashMap<(String, u64), Entry>>,
}

impl ClientTable {
    /// A table holding at most `capacity` clients, each live for `ttl`.
    pub fn new(ttl: Duration, capacity: usize) -> Self {
        Self {
            ttl,
            capacity,
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Record where `client_id` is reachable for `backend`.
    pub fn insert(&self, backend: &str, client_id: u64, addr: SocketAddr, now: Instant) {
        let mut entries = self.entries.lock().expect("client table poisoned");
        let key = (backend.to_string(), client_id);

        if !entries.contains_key(&key) && entries.len() >= self.capacity {
            // Compare on borrowed keys so the scan allocates nothing; the
            // client id is sender-chosen, so a full table must stay cheap to
            // insert into. Only the winning key is cloned.
            let oldest = entries
                .iter()
                .min_by_key(|(key, entry)| (entry.seen, key.0.as_str(), key.1))
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                entries.remove(&oldest);
            }
        }

        entries.insert(key, Entry { addr, seen: now });
    }

    /// Look up a live client address, expiring the entry if it is stale.
    pub fn get(&self, backend: &str, client_id: u64, now: Instant) -> Option<SocketAddr> {
        let mut entries = self.entries.lock().expect("client table poisoned");
        let key = (backend.to_string(), client_id);

        let entry = entries.get(&key).copied()?;
        if now.saturating_duration_since(entry.seen) > self.ttl {
            entries.remove(&key);
            return None;
        }

        Some(entry.addr)
    }

    /// Drop every entry older than the TTL.
    pub fn cleanup(&self, now: Instant) {
        let ttl = self.ttl;
        self.entries
            .lock()
            .expect("client table poisoned")
            .retain(|_, entry| now.saturating_duration_since(entry.seen) <= ttl);
    }

    /// Number of entries currently held.
    pub fn len(&self) -> usize {
        self.entries.lock().expect("client table poisoned").len()
    }

    /// Whether the table holds no entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
