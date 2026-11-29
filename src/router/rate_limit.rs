//! Per-source-IP token buckets shared by the discovery listener and connectors.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::Instant;

/// Per-source-IP token bucket, plus one bucket for the limiter as a whole.
pub(crate) struct RateLimiter {
    rate: f64,
    burst: f64,
    buckets: HashMap<IpAddr, Bucket>,
    /// Ceiling for everything this limiter serves; see [`GLOBAL_RATE_PER_SEC`].
    global: Bucket,
}

/// Hard cap on tracked sources.
const MAX_BUCKETS: usize = 4096;

/// Whole-limiter ceiling, in datagrams per second.
///
/// A source that never reuses an address - spoofed, or rotated by an attacker -
/// gets a fresh bucket every time, so per-source limits alone cannot bound what
/// one host makes the listener emit. This sits far above a busy 100-client LAN
/// (a few requests per second each, times the fan-out charge), so only a flood
/// reaches it.
const GLOBAL_RATE_PER_SEC: u32 = 2_000;

/// Burst allowance for the whole limiter, in datagrams.
const GLOBAL_BURST: u32 = 10_000;

struct Bucket {
    tokens: f64,
    last: Instant,
}

impl Bucket {
    fn full(burst: f64, now: Instant) -> Self {
        Self {
            tokens: burst,
            last: now,
        }
    }

    /// Credit the tokens earned since the last call, capped at `burst`.
    fn refill(&mut self, rate: f64, burst: f64, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.tokens = (self.tokens + elapsed * rate).min(burst);
        self.last = now;
    }

    /// Spend `cost`, reporting whether the bucket could afford it.
    fn take(&mut self, cost: f64) -> bool {
        if self.tokens >= cost {
            self.tokens -= cost;
            true
        } else {
            false
        }
    }
}

impl RateLimiter {
    pub(crate) fn new(rate: u32, burst: u32) -> Self {
        let burst = f64::from(burst.max(1));
        Self {
            rate: f64::from(rate),
            burst,
            buckets: HashMap::new(),
            global: Bucket::full(f64::from(GLOBAL_BURST), Instant::now()),
        }
    }

    pub(crate) fn allow(&mut self, ip: IpAddr, now: Instant) -> bool {
        self.allow_cost(ip, 1.0, now)
    }

    /// Consume `cost` tokens for one datagram; false when the source is short.
    ///
    /// Refills first, then charges. A cost below one is treated as one so a
    /// caller can never make a datagram free by charging a zero fan-out.
    pub(crate) fn allow_cost(&mut self, ip: IpAddr, cost: f64, now: Instant) -> bool {
        let cost = cost.max(1.0);
        let rate = self.rate;
        let burst = self.burst;

        // The whole-limiter bucket is charged first, so it also covers the
        // eviction work below. It bounds a source that arrives with a new
        // address every time.
        self.global
            .refill(f64::from(GLOBAL_RATE_PER_SEC), f64::from(GLOBAL_BURST), now);
        if !self.global.take(cost) {
            return false;
        }

        // Bound both memory and per-packet work under source-address spoofing.
        // Drop the least recently seen bucket rather than the whole table: a
        // clear handed every tracked source a fresh burst, so one flood lifted
        // the limit for everyone.
        if self.buckets.len() >= MAX_BUCKETS && !self.buckets.contains_key(&ip) {
            let oldest = self
                .buckets
                .iter()
                .min_by_key(|(_, bucket)| bucket.last)
                .map(|(ip, _)| *ip);
            if let Some(oldest) = oldest {
                self.buckets.remove(&oldest);
            }
        }

        let bucket = self
            .buckets
            .entry(ip)
            .or_insert_with(|| Bucket::full(burst, now));
        bucket.refill(rate, burst, now);
        bucket.take(cost)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn rate_limiter_memory_is_bounded() {
        let mut limiter = RateLimiter::new(20, 40);
        let now = Instant::now();

        for i in 0..20_000u32 {
            let ip = IpAddr::V4(std::net::Ipv4Addr::from(i.to_be_bytes()));
            let _ = limiter.allow(ip, now);
        }

        assert!(
            limiter.buckets.len() <= MAX_BUCKETS,
            "buckets grew to {}",
            limiter.buckets.len()
        );
    }

    #[test]
    fn a_discovery_request_is_charged_for_its_fan_out() {
        let mut limiter = RateLimiter::new(20, 40);
        let now = Instant::now();
        let ip = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1));

        // One token for the datagram, five more for five backends.
        let allowed = (0..20)
            .filter(|_| limiter.allow(ip, now) && limiter.allow_cost(ip, 5.0, now))
            .count();

        assert_eq!(allowed, 6, "a burst of 40 pays for six six-token requests");
    }

    #[test]
    fn a_flood_of_new_sources_does_not_reset_a_tracked_source() {
        let mut limiter = RateLimiter::new(20, 40);
        let start = Instant::now();
        let busy = IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 1));

        for _ in 0..20 {
            assert!(limiter.allow(busy, start));
        }

        // Overflow the table while keeping the busy source the most recently
        // seen. Clearing the table here, as the code used to, would hand it a
        // fresh burst.
        for i in 0..MAX_BUCKETS as u32 {
            let now = start + Duration::from_micros(u64::from(i));
            limiter.allow(busy, now);
            limiter.allow(
                IpAddr::V4(std::net::Ipv4Addr::from((i + 1).to_be_bytes())),
                now,
            );
        }

        assert!(
            !limiter.allow(busy, start + Duration::from_millis(5)),
            "filling the table must not refill a source that is over its budget"
        );
    }

    #[test]
    fn a_source_that_never_reuses_an_address_meets_the_whole_limiter() {
        let mut limiter = RateLimiter::new(20, 40);
        let now = Instant::now();

        // Every datagram arrives from a fresh address, so no per-source bucket
        // ever runs dry. The shared bucket is what stops one host turning
        // small requests into replies for as long as it has packets to send.
        let allowed = (0..=GLOBAL_BURST)
            .filter(|i| limiter.allow(IpAddr::V4(std::net::Ipv4Addr::from(i.to_be_bytes())), now))
            .count();

        assert_eq!(allowed, GLOBAL_BURST as usize);
    }
}
