//! Maps (backend, client network ID) to the client's UDP address for relay.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A backend's row key.
///
/// Interned once per connector from its registry key, so a relayed datagram
/// does not build a `String` merely to look up a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BackendId(u32);

#[derive(Debug, Clone, Copy)]
struct Entry {
    addr: SocketAddr,
    seen: Instant,
    /// Insertion order, used to recognise this entry's token in `order`.
    seq: u64,
}

/// The table's data, kept behind one lock so an eviction and the insert that
/// caused it are never observed apart.
#[derive(Debug, Default)]
struct TableState {
    entries: HashMap<(BackendId, u64), Entry>,
    /// Backend name to id, written once per connector.
    ids: HashMap<String, BackendId>,
    /// Sequence number handed to the next entry.
    next_seq: u64,
    /// Insertion-order tokens, oldest first. A token names the entry it
    /// describes by `(backend, client id, seq)`; a token whose entry has been
    /// refreshed or removed no longer matches and is skipped on eviction.
    order: VecDeque<(BackendId, u64, u64)>,
}

/// Bounded, expiring client routing table.
#[derive(Debug)]
pub struct ClientTable {
    ttl: Duration,
    capacity: usize,
    state: Mutex<TableState>,
}

impl ClientTable {
    /// A table holding at most `capacity` clients, each live for `ttl`.
    pub fn new(ttl: Duration, capacity: usize) -> Self {
        Self {
            ttl,
            capacity,
            state: Mutex::new(TableState::default()),
        }
    }

    /// The row key for `backend`, allocated once and reused from then on.
    pub fn intern(&self, backend: &str) -> BackendId {
        let mut state = self.state.lock().expect("client table poisoned");
        if let Some(id) = state.ids.get(backend) {
            return *id;
        }

        let id = BackendId(state.ids.len() as u32);
        state.ids.insert(backend.to_string(), id);
        id
    }

    /// Record where `client_id` is reachable for `backend`.
    ///
    /// Returns `true` when the client id was already known at a different
    /// address, which the caller counts as possible spoofing. The entry is
    /// overwritten regardless: a client that roams must keep working.
    pub fn insert(
        &self,
        backend: BackendId,
        client_id: u64,
        addr: SocketAddr,
        now: Instant,
    ) -> bool {
        let mut state = self.state.lock().expect("client table poisoned");
        let key = (backend, client_id);

        let replaced = state
            .entries
            .get(&key)
            .is_some_and(|entry| entry.addr != addr);

        // A known id does not grow the table, so only an id the table has not
        // seen needs room made for it. Evicting on every refresh would drop an
        // unrelated live client each time their peer sent a datagram.
        if !state.entries.contains_key(&key) {
            while state.entries.len() >= self.capacity {
                if !Self::evict_oldest(&mut state) {
                    break;
                }
            }
        }

        let seq = state.next_seq;
        state.next_seq = state.next_seq.wrapping_add(1);
        state.entries.insert(
            key,
            Entry {
                addr,
                seen: now,
                seq,
            },
        );
        state.order.push_back((backend, client_id, seq));

        // Refreshed entries leave their old token behind; drop those once they
        // outnumber the live ones many times over.
        if state.order.len() > self.capacity.saturating_mul(4).max(64) {
            let TableState { order, entries, .. } = &mut *state;
            Self::compact(order, entries);
        }

        replaced
    }

    /// Remove the oldest entry still described by the front of `order`.
    ///
    /// Tokens whose entry was refreshed or removed in the meantime are
    /// discarded. Returns `false` when no live token was left.
    fn evict_oldest(state: &mut TableState) -> bool {
        while let Some((backend, client_id, seq)) = state.order.pop_front() {
            let key = (backend, client_id);
            let live = state
                .entries
                .get(&key)
                .is_some_and(|entry| entry.seq == seq);
            if live {
                state.entries.remove(&key);
                return true;
            }
        }
        false
    }

    /// Drop tokens whose entry has since been refreshed or removed.
    fn compact(
        order: &mut VecDeque<(BackendId, u64, u64)>,
        entries: &HashMap<(BackendId, u64), Entry>,
    ) {
        order.retain(|(backend, id, seq)| {
            entries
                .get(&(*backend, *id))
                .is_some_and(|entry| entry.seq == *seq)
        })
    }

    /// Look up a live client address, expiring the entry if it is stale.
    pub fn get(&self, backend: BackendId, client_id: u64, now: Instant) -> Option<SocketAddr> {
        let mut state = self.state.lock().expect("client table poisoned");
        let key = (backend, client_id);

        let entry = state.entries.get(&key).copied()?;
        if now.saturating_duration_since(entry.seen) > self.ttl {
            state.entries.remove(&key);
            return None;
        }

        Some(entry.addr)
    }

    /// Drop every entry older than the TTL.
    pub fn cleanup(&self, now: Instant) {
        let ttl = self.ttl;
        self.state
            .lock()
            .expect("client table poisoned")
            .entries
            .retain(|_, entry| now.saturating_duration_since(entry.seen) <= ttl);
    }

    /// Number of entries currently held.
    pub fn len(&self) -> usize {
        self.state
            .lock()
            .expect("client table poisoned")
            .entries
            .len()
    }

    /// Whether the table holds no entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
