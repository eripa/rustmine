//! Regression guard for the eviction path: filling the table at capacity must
//! not cost one allocation per tracked client.
//!
//! The client id is sender-chosen, so keeping the table full is free for a
//! remote sender. Before this guard, each insert at capacity cloned the key of
//! every entry (`min_by_key(|(key, _)| (entry.seen, (*key).clone()))`), which
//! is one heap allocation per tracked client, per datagram.

use rustmine::router::client_table::ClientTable;
use std::alloc::{GlobalAlloc, Layout, System};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

struct CountingAlloc;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

// Test-binary only: wraps the system allocator to count calls.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAlloc = CountingAlloc;

fn addr(port: u16) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, port))
}

#[test]
fn inserting_at_capacity_does_not_allocate_per_tracked_client() {
    const CAPACITY: usize = 2048;

    let table = ClientTable::new(Duration::from_secs(300), CAPACITY);
    let world = table.intern("static/world");
    let start = Instant::now();

    for i in 0..CAPACITY as u64 {
        table.insert(world, i, addr(1000 + (i % 1000) as u16), start);
    }

    // Every prior slot is full; this insert must evict one entry first.
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    table.insert(
        world,
        CAPACITY as u64,
        addr(999),
        start + Duration::from_millis(1),
    );
    let allocated = ALLOCATIONS.load(Ordering::Relaxed) - before;

    assert_eq!(table.len(), CAPACITY, "the table stays at its bound");
    assert!(
        allocated <= 32,
        "one insert at capacity allocated {allocated} times; eviction should not \
         allocate once per tracked client"
    );
}

#[test]
fn eviction_keeps_the_most_recently_seen_entries() {
    let table = ClientTable::new(Duration::from_secs(300), 3);
    let world = table.intern("static/world");
    let start = Instant::now();

    table.insert(world, 1, addr(1), start);
    table.insert(world, 2, addr(2), start + Duration::from_millis(1));
    table.insert(world, 3, addr(3), start + Duration::from_millis(2));
    // The oldest is id 1; evict it.
    table.insert(world, 4, addr(4), start + Duration::from_millis(3));

    let now = start + Duration::from_millis(4);
    assert_eq!(table.get(world, 1, now), None, "oldest evicted");
    assert!(table.get(world, 2, now).is_some());
    assert!(table.get(world, 3, now).is_some());
    assert!(table.get(world, 4, now).is_some());
}

#[test]
fn refreshing_and_looking_up_a_client_does_not_allocate() {
    let table = ClientTable::new(Duration::from_secs(300), 16);
    let world = table.intern("static/world");
    let now = Instant::now();
    table.insert(world, 7, addr(1000), now);

    let before = ALLOCATIONS.load(Ordering::Relaxed);
    table.insert(world, 7, addr(1000), now);
    assert!(table.get(world, 7, now).is_some());
    let allocated = ALLOCATIONS.load(Ordering::Relaxed) - before;

    // One stray allocation is allowed because the counter is shared with the
    // tests running in parallel; before the key was interned this pair built
    // two `String`s.
    assert!(
        allocated <= 1,
        "a refresh and a lookup allocated {allocated} times"
    );
}
