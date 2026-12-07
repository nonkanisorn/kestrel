use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;
use tokio::time::Instant;

/// Asynchronous token-bucket bandwidth limiter (`0` = unlimited).
#[derive(Debug, Clone)]
pub struct TokenBucketLimiter {
    inner: Arc<Mutex<BucketState>>,
}

#[derive(Debug)]
struct BucketState {
    bytes_per_sec: u64,
    tokens: f64,
    last_refill: Instant,
}

impl TokenBucketLimiter {
    /// Creates a new limiter with `bytes_per_sec` (`0` means unlimited).
    pub fn new(bytes_per_sec: u64) -> Self {
        Self {
            inner: Arc::new(Mutex::new(BucketState {
                bytes_per_sec,
                tokens: bytes_per_sec as f64,
                last_refill: Instant::now(),
            })),
        }
    }

    /// Updates the rate limit dynamically at runtime (`0` disables throttling).
    pub async fn set_limit(&self, bytes_per_sec: u64) {
        let mut state = self.inner.lock().await;
        state.bytes_per_sec = bytes_per_sec;
        state.tokens = bytes_per_sec as f64;
        state.last_refill = Instant::now();
    }

    /// Waits until `bytes` tokens are available under the configured rate limit.
    pub async fn acquire(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        loop {
            let sleep_dur = {
                let mut state = self.inner.lock().await;
                if state.bytes_per_sec == 0 {
                    return;
                }
                let now = Instant::now();
                let elapsed = now.duration_since(state.last_refill).as_secs_f64();
                let rate = state.bytes_per_sec as f64;
                state.tokens = (state.tokens + elapsed * rate).min(rate);
                state.last_refill = now;

                let needed = bytes as f64;
                if state.tokens >= needed {
                    state.tokens -= needed;
                    return;
                }
                let deficit = needed - state.tokens;
                state.tokens = 0.0;
                Duration::from_secs_f64((deficit / rate).max(0.005))
            };
            tokio::time::sleep(sleep_dur).await;
        }
    }
}
