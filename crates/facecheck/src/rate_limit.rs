//! Per-client token bucket rate limiter.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use uuid::Uuid;

/// Source of monotonic time (replaced by a fake clock in tests).
pub type Clock = Arc<dyn Fn() -> Duration + Send + Sync>;

/// Clock based on `Instant`, counting from now.
pub fn system_clock() -> Clock {
    let start = Instant::now();
    Arc::new(move || start.elapsed())
}

struct Bucket {
    tokens: f64,
    last: Duration,
}

/// Capacity is `per_minute` tokens, refilled at `per_minute / 60` tokens per second.
/// Every request costs one token. `per_minute == 0` disables limiting.
pub struct RateLimiter {
    per_minute: u32,
    clock: Clock,
    buckets: Mutex<HashMap<Uuid, Bucket>>,
}

/// How many checks happen between sweeps of idle buckets.
const SWEEP_EVERY: usize = 1024;

impl RateLimiter {
    pub fn new(per_minute: u32, clock: Clock) -> Self {
        Self {
            per_minute,
            clock,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    pub fn enabled(&self) -> bool {
        self.per_minute > 0
    }

    /// Takes one token for `client`. On refusal returns the seconds to wait (at least 1).
    pub fn check(&self, client: Uuid) -> Result<(), u64> {
        if !self.enabled() {
            return Ok(());
        }
        let now = (self.clock)();
        let capacity = f64::from(self.per_minute);
        let rate = capacity / 60.0;
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        if buckets.len() >= SWEEP_EVERY {
            // A bucket that would be full again is the same as a missing one.
            buckets.retain(|_, b| {
                let idle = now.saturating_sub(b.last).as_secs_f64();
                b.tokens + idle * rate < capacity
            });
        }

        let bucket = buckets.entry(client).or_insert(Bucket {
            tokens: capacity,
            last: now,
        });
        let idle = now.saturating_sub(bucket.last).as_secs_f64();
        bucket.tokens = (bucket.tokens + idle * rate).min(capacity);
        bucket.last = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            Ok(())
        } else {
            let wait = (1.0 - bucket.tokens) / rate;
            Err((wait.ceil() as u64).max(1))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    fn fake_clock() -> (Clock, Arc<AtomicU64>) {
        let millis = Arc::new(AtomicU64::new(0));
        let shared = millis.clone();
        (
            Arc::new(move || Duration::from_millis(shared.load(Ordering::SeqCst))),
            millis,
        )
    }

    #[test]
    fn allows_a_burst_then_refuses() {
        let (clock, _) = fake_clock();
        let limiter = RateLimiter::new(3, clock);
        let client = Uuid::new_v4();
        for _ in 0..3 {
            assert!(limiter.check(client).is_ok());
        }
        // 3 per minute is one token every 20 seconds.
        assert_eq!(limiter.check(client), Err(20));
    }

    #[test]
    fn refills_over_time() {
        let (clock, millis) = fake_clock();
        let limiter = RateLimiter::new(60, clock);
        let client = Uuid::new_v4();
        for _ in 0..60 {
            assert!(limiter.check(client).is_ok());
        }
        assert_eq!(limiter.check(client), Err(1));
        millis.store(1000, Ordering::SeqCst);
        assert!(limiter.check(client).is_ok());
        assert!(limiter.check(client).is_err());
        // Never more than the capacity, however long the idle time was.
        millis.store(10 * 60 * 1000, Ordering::SeqCst);
        for _ in 0..60 {
            assert!(limiter.check(client).is_ok());
        }
        assert!(limiter.check(client).is_err());
    }

    #[test]
    fn clients_do_not_affect_each_other() {
        let (clock, _) = fake_clock();
        let limiter = RateLimiter::new(1, clock);
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        assert!(limiter.check(a).is_ok());
        assert!(limiter.check(a).is_err());
        assert!(limiter.check(b).is_ok());
    }

    #[test]
    fn zero_disables_the_limit() {
        let (clock, _) = fake_clock();
        let limiter = RateLimiter::new(0, clock);
        let client = Uuid::new_v4();
        for _ in 0..10_000 {
            assert!(limiter.check(client).is_ok());
        }
    }

    #[test]
    fn idle_buckets_are_swept() {
        let (clock, millis) = fake_clock();
        let limiter = RateLimiter::new(60, clock);
        for _ in 0..SWEEP_EVERY {
            limiter.check(Uuid::new_v4()).unwrap();
        }
        millis.store(60_000, Ordering::SeqCst);
        limiter.check(Uuid::new_v4()).unwrap();
        assert!(limiter.buckets.lock().unwrap().len() < SWEEP_EVERY);
    }
}
