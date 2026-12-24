//! A token bucket, so a runaway server cannot make this Mac read its messages nonstop.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

pub struct TokenBucket {
    capacity: f64,
    per_second: f64,
    state: Mutex<(f64, Option<Instant>)>,
}

impl TokenBucket {
    /// Holds `capacity` tokens and refills all of them over `period`.
    pub fn new(capacity: u32, period: Duration) -> Self {
        let capacity = f64::from(capacity);
        Self {
            capacity,
            per_second: capacity / period.as_secs_f64(),
            state: Mutex::new((capacity, None)),
        }
    }

    pub fn per_minute(requests: u32) -> Self {
        Self::new(requests, Duration::from_secs(60))
    }

    pub fn try_take(&self) -> bool {
        self.try_take_at(Instant::now())
    }

    pub fn try_take_at(&self, now: Instant) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (tokens, last) = &mut *state;
        if let Some(last) = last {
            let elapsed = now.saturating_duration_since(*last).as_secs_f64();
            *tokens = (*tokens + elapsed * self.per_second).min(self.capacity);
        }
        *last = Some(now);
        if *tokens >= 1.0 {
            *tokens -= 1.0;
            true
        } else {
            false
        }
    }
}
