
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::policy::{BucketConfig, RateLimitSection};

#[derive(Debug, Clone)]
pub struct TokenBucket {
    capacity: f64,
    tokens: f64,
    per_second: f64,
    last: Instant,
}

impl TokenBucket {
    pub fn new(cfg: BucketConfig, now: Instant) -> Self {
        let capacity = cfg.burst.max(1) as f64;
        Self { capacity, tokens: capacity, per_second: cfg.per_second, last: now }
    }

    fn refill(&mut self, now: Instant) {
        let dt = now.saturating_duration_since(self.last).as_secs_f64();
        self.tokens = (self.tokens + dt * self.per_second).min(self.capacity);
        self.last = now;
    }

    fn wait_time(&self) -> Duration {
        if self.tokens >= 1.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64((1.0 - self.tokens) / self.per_second)
        }
    }

    pub fn try_take(&mut self, now: Instant) -> Result<(), Duration> {
        self.refill(now);
        let wait = self.wait_time();
        if wait.is_zero() {
            self.tokens -= 1.0;
            Ok(())
        } else {
            Err(wait)
        }
    }
}

struct State {
    global: TokenBucket,
    per_tool: HashMap<String, TokenBucket>,
}

pub struct RateLimiter {
    tool_cfg: BTreeMap<String, BucketConfig>,
    state: Mutex<State>,
}

impl RateLimiter {
    pub fn new(cfg: &RateLimitSection) -> Self {
        Self::new_at(cfg, Instant::now())
    }

    pub fn new_at(cfg: &RateLimitSection, now: Instant) -> Self {
        let global = TokenBucket::new(
            BucketConfig { per_second: cfg.per_second, burst: cfg.burst },
            now,
        );
        Self {
            tool_cfg: cfg.tools.clone(),
            state: Mutex::new(State { global, per_tool: HashMap::new() }),
        }
    }

    pub fn check(&self, tool: &str) -> Result<(), Duration> {
        self.check_at(tool, Instant::now())
    }

    pub fn check_at(&self, tool: &str, now: Instant) -> Result<(), Duration> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.global.refill(now);
        let mut wait = st.global.wait_time();
        if let Some(cfg) = self.tool_cfg.get(tool) {
            let b = st
                .per_tool
                .entry(tool.to_string())
                .or_insert_with(|| TokenBucket::new(*cfg, now));
            b.refill(now);
            wait = wait.max(b.wait_time());
        }
        if !wait.is_zero() {
            return Err(wait);
        }
        st.global.tokens -= 1.0;
        if let Some(b) = st.per_tool.get_mut(tool) {
            b.tokens -= 1.0;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(per_second: f64, burst: u32) -> RateLimitSection {
        RateLimitSection { per_second, burst, tools: BTreeMap::new() }
    }

    #[test]
    fn burst_then_refill() {
        let t0 = Instant::now();
        let rl = RateLimiter::new_at(&cfg(2.0, 3), t0);
        for _ in 0..3 {
            assert!(rl.check_at("screenshot", t0).is_ok());
        }
        let wait = rl.check_at("screenshot", t0).unwrap_err();
        assert!(wait > Duration::from_millis(400) && wait <= Duration::from_millis(500));
        assert!(rl.check_at("screenshot", t0 + Duration::from_millis(500)).is_ok());
        assert!(rl.check_at("screenshot", t0 + Duration::from_millis(500)).is_err());
    }

    #[test]
    fn refill_is_capped_at_burst() {
        let t0 = Instant::now();
        let rl = RateLimiter::new_at(&cfg(100.0, 2), t0);
        let later = t0 + Duration::from_secs(60);
        assert!(rl.check_at("a", later).is_ok());
        assert!(rl.check_at("a", later).is_ok());
        assert!(rl.check_at("a", later).is_err());
    }

    #[test]
    fn per_tool_bucket_does_not_drain_global_on_refusal() {
        let t0 = Instant::now();
        let mut c = cfg(1.0, 2);
        c.tools.insert("type_text".into(), BucketConfig { per_second: 0.1, burst: 1 });
        let rl = RateLimiter::new_at(&c, t0);
        assert!(rl.check_at("type_text", t0).is_ok());
        let wait = rl.check_at("type_text", t0).unwrap_err();
        assert!(wait > Duration::from_secs(9));
        assert!(rl.check_at("screenshot", t0).is_ok());
        assert!(rl.check_at("screenshot", t0).is_err());
    }
}
