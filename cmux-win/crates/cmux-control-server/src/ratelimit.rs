//! Per-connection backpressure for polling clients. Ports `ControlClientRateLimiter.swift`.
//!
//! A token bucket that **never sleeps and never waits for the main actor**. It either admits a
//! request or returns a retry hint, so backpressure lands on the one hot client while unrelated
//! clients continue through the pool.
//!
//! Only [`cmux_control_wire::is_polling_method`] names are metered. Mutating commands and one-shot
//! probes are always admitted: losing a mutation to backpressure is worse than serving a hot reader,
//! because the caller cannot tell a refused split from a failed one.

use cmux_control_wire::is_polling_method;

/// Token-bucket tuning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimitConfig {
    /// Polling requests admitted immediately for a new client.
    ///
    /// The default of 9 covers the tmux compatibility read fan-out — a single `cmux` invocation that
    /// mirrors tmux state issues several reads at once, and refusing part of that burst would break
    /// a working integration. Refill still bounds *sustained* polling.
    pub burst: u32,
    /// Nanoseconds to refill one token.
    pub refill_interval_ns: u64,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            burst: 9,
            refill_interval_ns: 100_000_000,
        }
    }
}

impl RateLimitConfig {
    /// Clamp to a positive burst and a non-zero interval.
    ///
    /// Without this the limiter could silently become an unbounded admission path — a zero burst
    /// with a zero interval admits everything.
    pub fn sanitized(self) -> Self {
        Self {
            burst: self.burst.max(1),
            refill_interval_ns: self.refill_interval_ns.max(1),
        }
    }
}

/// The admission outcome for one command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// The command may execute now.
    Allowed,
    /// Retry after this many milliseconds. Always at least 1 — a hint of 0 would invite a spin.
    Limited {
        /// Milliseconds to wait.
        retry_after_ms: u64,
    },
}

/// A token bucket for one client connection.
///
/// The clock is injected so the refill arithmetic is testable without sleeping.
#[derive(Debug)]
pub struct RateLimiter {
    config: RateLimitConfig,
    tokens: u32,
    last_refill_ns: u64,
}

impl RateLimiter {
    /// Create a limiter starting with a full burst.
    pub fn new(config: RateLimitConfig, now_ns: u64) -> Self {
        let config = config.sanitized();
        Self {
            config,
            tokens: config.burst,
            last_refill_ns: now_ns,
        }
    }

    /// Admit a command, or return a retry hint.
    pub fn admit(&mut self, method: &str, now_ns: u64) -> Decision {
        if !is_polling_method(method) {
            return Decision::Allowed;
        }
        self.refill(now_ns);
        if self.tokens == 0 {
            return Decision::Limited {
                retry_after_ms: self.retry_after_ms(now_ns),
            };
        }
        self.tokens -= 1;
        Decision::Allowed
    }

    /// Restore a full burst, for a newly authenticated or reused connection.
    pub fn reset(&mut self, now_ns: u64) {
        self.tokens = self.config.burst;
        self.last_refill_ns = now_ns;
    }

    /// Tokens currently available.
    pub fn tokens(&self) -> u32 {
        self.tokens
    }

    fn refill(&mut self, now_ns: u64) {
        let elapsed = now_ns.saturating_sub(self.last_refill_ns);
        if elapsed < self.config.refill_interval_ns {
            return;
        }
        let additions = elapsed / self.config.refill_interval_ns;
        self.tokens = self
            .config
            .burst
            .min(self.tokens.saturating_add(additions.min(u64::from(u32::MAX)) as u32));
        self.last_refill_ns = now_ns;
    }

    /// Milliseconds until the next token, rounded **up**.
    ///
    /// Rounding down would hand back a hint that expires a fraction too early, so a well-behaved
    /// client would retry and be refused again — turning one refusal into a tight loop.
    fn retry_after_ms(&self, now_ns: u64) -> u64 {
        let elapsed = now_ns.saturating_sub(self.last_refill_ns);
        let remainder = elapsed % self.config.refill_interval_ns;
        let remaining = self.config.refill_interval_ns - remainder;
        let rounded = remaining.saturating_add(999_999);
        (rounded / 1_000_000).max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    fn limiter() -> RateLimiter {
        RateLimiter::new(RateLimitConfig::default(), 0)
    }

    #[test]
    fn non_polling_commands_are_never_metered() {
        let mut l = limiter();
        // Drain the bucket with polling reads.
        for _ in 0..9 {
            assert_eq!(l.admit("window.list", 0), Decision::Allowed);
        }
        assert!(matches!(l.admit("window.list", 0), Decision::Limited { .. }));
        // A mutation still goes through — and does not consume a token.
        for method in ["surface.split", "surface.send_text", "workspace.create"] {
            assert_eq!(l.admit(method, 0), Decision::Allowed, "{method}");
        }
        assert_eq!(l.tokens(), 0, "mutations must not consume tokens");
    }

    #[test]
    fn the_burst_covers_the_tmux_read_fan_out() {
        // 9 is not arbitrary: one `cmux` invocation mirroring tmux state issues several reads at
        // once, and refusing part of that burst would break a working integration.
        let mut l = limiter();
        for i in 0..9 {
            assert_eq!(l.admit("surface.list", 0), Decision::Allowed, "read {i}");
        }
        assert!(matches!(l.admit("surface.list", 0), Decision::Limited { .. }));
    }

    #[test]
    fn tokens_refill_one_per_interval() {
        let mut l = limiter();
        for _ in 0..9 {
            l.admit("pane.list", 0);
        }
        assert!(matches!(l.admit("pane.list", 0), Decision::Limited { .. }));
        // One interval later, exactly one token is back.
        assert_eq!(l.admit("pane.list", 100 * MS), Decision::Allowed);
        assert!(matches!(
            l.admit("pane.list", 100 * MS),
            Decision::Limited { .. }
        ));
    }

    #[test]
    fn refill_never_exceeds_the_burst() {
        let mut l = limiter();
        for _ in 0..9 {
            l.admit("pane.list", 0);
        }
        // An hour later the bucket is full, not overflowing.
        l.admit("pane.list", 3_600 * 1_000 * MS);
        assert_eq!(l.tokens(), 8, "one of the nine was just spent");
    }

    #[test]
    fn the_retry_hint_is_rounded_up_and_never_zero() {
        // Rounding down hands back a hint that expires early, so a well-behaved client retries and
        // is refused again — one refusal becomes a tight loop.
        let mut l = limiter();
        for _ in 0..9 {
            l.admit("system.top", 0);
        }
        // 1 ns after the refill point: 99.999999 ms remain, which must round to 100, not 99.
        let Decision::Limited { retry_after_ms } = l.admit("system.top", 1) else {
            panic!("expected Limited");
        };
        assert_eq!(retry_after_ms, 100);

        // Immediately at the boundary the remaining time is a full interval.
        let Decision::Limited { retry_after_ms } = l.admit("system.top", 0) else {
            panic!("expected Limited");
        };
        assert_eq!(retry_after_ms, 100);
        assert!(retry_after_ms >= 1);
    }

    #[test]
    fn a_reset_restores_the_full_burst() {
        let mut l = limiter();
        for _ in 0..9 {
            l.admit("window.list", 0);
        }
        l.reset(5 * MS);
        assert_eq!(l.tokens(), 9);
        assert_eq!(l.admit("window.list", 5 * MS), Decision::Allowed);
    }

    #[test]
    fn a_degenerate_config_cannot_become_an_unbounded_admission_path() {
        // Zero burst with a zero interval would divide by zero or admit everything.
        let config = RateLimitConfig {
            burst: 0,
            refill_interval_ns: 0,
        }
        .sanitized();
        assert_eq!(config.burst, 1);
        assert_eq!(config.refill_interval_ns, 1);
        let mut l = RateLimiter::new(config, 0);
        assert_eq!(l.admit("window.list", 0), Decision::Allowed);
        assert!(matches!(l.admit("window.list", 0), Decision::Limited { .. }));
    }

    #[test]
    fn a_clock_that_goes_backwards_does_not_panic_or_grant_tokens() {
        // Monotonic clocks are monotonic, but the limiter is handed one rather than reading it, so a
        // caller mistake must not underflow the subtraction.
        let mut l = RateLimiter::new(RateLimitConfig::default(), 1_000 * MS);
        for _ in 0..9 {
            l.admit("window.list", 1_000 * MS);
        }
        assert!(matches!(
            l.admit("window.list", 0),
            Decision::Limited { .. }
        ));
    }

    #[test]
    fn v1_and_v2_spellings_share_one_bucket() {
        // Otherwise a client could double its polling budget by alternating the two names for the
        // same read.
        let mut l = limiter();
        for _ in 0..5 {
            assert_eq!(l.admit("read_screen", 0), Decision::Allowed);
        }
        for _ in 0..4 {
            assert_eq!(l.admit("surface.read_text", 0), Decision::Allowed);
        }
        assert!(matches!(
            l.admit("read_screen", 0),
            Decision::Limited { .. }
        ));
    }
}
