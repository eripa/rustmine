//! Per-source-IP token buckets shared by the discovery listener and connectors.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::Instant;

/// Per-source-IP token bucket.
pub(crate) struct RateLimiter {
    rate: f64,
    burst: f64,
    buckets: HashMap<IpAddr, Bucket>,
}

/// Hard cap on tracked sources.
const MAX_BUCKETS: usize = 4096;

struct Bucket {
    tokens: f64,
    last: Instant,
}

impl RateLimiter {
    pub(crate) fn new(rate: u32, burst: u32) -> Self {
        let burst = f64::from(burst.max(1));
        Self {
            rate: f64::from(rate),
            burst,
            buckets: HashMap::new(),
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
        // Bound both memory and per-packet work under source-address spoofing:
        // losing the whole table costs each source at most one extra burst.
        if self.buckets.len() >= MAX_BUCKETS && !self.buckets.contains_key(&ip) {
            self.buckets.clear();
        }

        let burst = self.burst;
        let rate = self.rate;
        let bucket = self.buckets.entry(ip).or_insert(Bucket {
            tokens: burst,
            last: now,
        });

        let elapsed = now.saturating_duration_since(bucket.last).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * rate).min(burst);
        bucket.last = now;

        let cost = cost.max(1.0);
        if bucket.tokens >= cost {
            bucket.tokens -= cost;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
