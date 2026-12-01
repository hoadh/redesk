//! Reconnect schedule: exponential backoff with jitter, base 1 s, cap 30 s, at most 20 attempts.
//!
//! Delay bounds for retry number `n` (1-based):
//! * [`Jitter::Full`]: `0 ..= min(cap, base * 2^(n-1))`;
//! * [`Jitter::Decorrelated`] (default): `base ..= min(cap, 3 * previous_delay)`, so a herd of
//!   clients that lost the same server spreads out instead of retrying in lockstep, and no retry
//!   is ever immediate.
//!
//! The policy never retries what a person or the security policy decided: user close, failed
//! authentication, rejected trust and blocked downgrades stop it, whatever `retryable` says.
//! Randomness comes from a seeded generator so tests are deterministic; production seeds it from
//! a random UUID.

use std::time::Duration;

use super::state::DisconnectReason;
use super::system_events::SystemEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Jitter {
    Full,
    Decorrelated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconnectConfig {
    pub base: Duration,
    pub cap: Duration,
    pub max_attempts: u32,
    pub jitter: Jitter,
}

impl Default for ReconnectConfig {
    fn default() -> Self {
        Self {
            base: Duration::from_secs(1),
            cap: Duration::from_secs(30),
            max_attempts: 20,
            jitter: Jitter::Decorrelated,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GiveUp {
    /// The reason is not retryable.
    NotRetryable,
    /// The user or the security policy ended it.
    Decisive,
    MaxAttempts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectDecision {
    Retry { attempt: u32, delay: Duration },
    GiveUp(GiveUp),
}

/// SplitMix64: tiny, fast and good enough for jitter (not for anything secret).
#[derive(Debug, Clone)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `lo..=hi` (milliseconds); the modulo bias is irrelevant for jitter.
    fn between(&mut self, lo: u64, hi: u64) -> u64 {
        if hi <= lo {
            return lo;
        }
        lo + self.next() % (hi - lo + 1)
    }
}

#[derive(Debug, Clone)]
pub struct ReconnectPolicy {
    config: ReconnectConfig,
    rng: SplitMix64,
    attempt: u32,
    previous: Duration,
}

impl ReconnectPolicy {
    pub fn new(config: ReconnectConfig, seed: u64) -> Self {
        Self {
            config,
            rng: SplitMix64(seed),
            attempt: 0,
            previous: config.base,
        }
    }

    /// Seeded from a random UUID.
    pub fn from_entropy(config: ReconnectConfig) -> Self {
        Self::new(config, uuid::Uuid::new_v4().as_u128() as u64)
    }

    /// Retries scheduled since the last successful connection.
    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    pub fn max_attempts(&self) -> u32 {
        self.config.max_attempts
    }

    /// Call when a connection was established: the schedule starts over.
    pub fn reset(&mut self) {
        self.attempt = 0;
        self.previous = self.config.base;
    }

    /// True when `event` should cut a pending backoff short (resume, network change).
    pub fn on_system_event(&self, event: SystemEvent) -> bool {
        event.triggers_reconnect()
    }

    /// What to do after an attempt ended with `reason`. Counts the attempt on `Retry`.
    pub fn decide(&mut self, reason: &DisconnectReason) -> ReconnectDecision {
        if reason.code.is_decisive() {
            return ReconnectDecision::GiveUp(GiveUp::Decisive);
        }
        if !reason.retryable {
            return ReconnectDecision::GiveUp(GiveUp::NotRetryable);
        }
        if self.attempt >= self.config.max_attempts {
            return ReconnectDecision::GiveUp(GiveUp::MaxAttempts);
        }
        self.attempt += 1;
        let delay = self.next_delay();
        self.previous = delay;
        ReconnectDecision::Retry {
            attempt: self.attempt,
            delay,
        }
    }

    fn next_delay(&mut self) -> Duration {
        let ms = |d: Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
        let (base, cap) = (ms(self.config.base), ms(self.config.cap));
        let exponent = (self.attempt - 1).min(32);
        let picked = match self.config.jitter {
            Jitter::Full => {
                let ceiling = base.saturating_mul(1u64 << exponent).min(cap);
                self.rng.between(0, ceiling)
            }
            Jitter::Decorrelated => {
                let ceiling = ms(self.previous).saturating_mul(3).min(cap).max(base);
                self.rng.between(base, ceiling)
            }
        };
        Duration::from_millis(picked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::state::DisconnectCode;

    fn lost() -> DisconnectReason {
        DisconnectReason::new(DisconnectCode::NetworkLost)
    }

    fn delays(policy: &mut ReconnectPolicy) -> Vec<Duration> {
        std::iter::from_fn(|| match policy.decide(&lost()) {
            ReconnectDecision::Retry { delay, .. } => Some(delay),
            ReconnectDecision::GiveUp(_) => None,
        })
        .collect()
    }

    #[test]
    fn full_jitter_stays_within_the_exponential_ceiling() {
        for seed in 0..50 {
            let cfg = ReconnectConfig {
                jitter: Jitter::Full,
                ..ReconnectConfig::default()
            };
            let all = delays(&mut ReconnectPolicy::new(cfg, seed));
            assert_eq!(all.len(), 20);
            for (i, d) in all.iter().enumerate() {
                let ceiling = Duration::from_secs(1 << i.min(5)).min(Duration::from_secs(30));
                assert!(
                    *d <= ceiling,
                    "seed {seed} retry {}: {d:?} > {ceiling:?}",
                    i + 1
                );
            }
        }
    }

    #[test]
    fn decorrelated_jitter_is_bounded_by_base_cap_and_three_times_previous() {
        for seed in 0..50 {
            let all = delays(&mut ReconnectPolicy::new(ReconnectConfig::default(), seed));
            assert_eq!(all.len(), 20);
            let mut prev = Duration::from_secs(1);
            for d in &all {
                assert!(
                    *d >= Duration::from_secs(1) && *d <= Duration::from_secs(30),
                    "{d:?}"
                );
                assert!(
                    *d <= (prev * 3).min(Duration::from_secs(30)),
                    "{d:?} after {prev:?}"
                );
                prev = *d;
            }
        }
    }

    #[test]
    fn same_seed_same_schedule_different_seed_differs() {
        let cfg = ReconnectConfig::default();
        let a = delays(&mut ReconnectPolicy::new(cfg, 7));
        assert_eq!(a, delays(&mut ReconnectPolicy::new(cfg, 7)));
        assert_ne!(a, delays(&mut ReconnectPolicy::new(cfg, 8)));
    }

    #[test]
    fn gives_up_after_max_attempts_and_reset_restarts() {
        let cfg = ReconnectConfig {
            max_attempts: 3,
            ..ReconnectConfig::default()
        };
        let mut p = ReconnectPolicy::new(cfg, 1);
        assert_eq!(delays(&mut p).len(), 3);
        assert_eq!(
            p.decide(&lost()),
            ReconnectDecision::GiveUp(GiveUp::MaxAttempts)
        );
        p.reset();
        assert!(matches!(
            p.decide(&lost()),
            ReconnectDecision::Retry { attempt: 1, .. }
        ));
    }

    #[test]
    fn decisive_and_non_retryable_reasons_stop_immediately() {
        let mut p = ReconnectPolicy::new(ReconnectConfig::default(), 1);
        for code in [
            DisconnectCode::UserRequested,
            DisconnectCode::AuthFailed,
            DisconnectCode::TrustRejected,
            DisconnectCode::DowngradeBlocked,
        ] {
            // Even when a connector wrongly marks them retryable.
            let reason = DisconnectReason::new(code).with_retryable(true);
            assert_eq!(
                p.decide(&reason),
                ReconnectDecision::GiveUp(GiveUp::Decisive)
            );
        }
        let permanent = DisconnectReason::new(DisconnectCode::ProtocolError);
        assert_eq!(
            p.decide(&permanent),
            ReconnectDecision::GiveUp(GiveUp::NotRetryable)
        );
        assert_eq!(p.attempt(), 0);
    }

    #[test]
    fn only_resume_and_network_change_shorten_the_wait() {
        let p = ReconnectPolicy::new(ReconnectConfig::default(), 1);
        assert!(p.on_system_event(SystemEvent::Resume));
        assert!(p.on_system_event(SystemEvent::NetworkChanged));
        assert!(!p.on_system_event(SystemEvent::Suspend));
    }
}
