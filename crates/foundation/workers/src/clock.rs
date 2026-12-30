//! The clock timers and the stuck-poll monitor read: the platform's monotonic
//! clock natively, a regolith `Env`'s clock where the caller has one, or a
//! clock the caller supplies (wasm has no default).

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Monotonic microseconds from an arbitrary origin.
pub trait Clock: Send + Sync + fmt::Debug {
    /// The current time.
    fn now_micros(&self) -> u64;
}

/// The platform's monotonic clock (`std::time::Instant`).
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
#[derive(Debug)]
pub struct StdClock {
    origin: std::time::Instant,
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
impl StdClock {
    /// A clock whose origin is now.
    pub fn new() -> StdClock {
        StdClock {
            origin: std::time::Instant::now(),
        }
    }
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
impl Default for StdClock {
    fn default() -> Self {
        StdClock::new()
    }
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
impl Clock for StdClock {
    fn now_micros(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_micros()).unwrap_or(u64::MAX)
    }
}

/// A regolith [`Env`](regolith::Env)'s monotonic clock, so timers and the
/// database measure time alike. A missing or stale reading holds time at
/// the highest tick seen until the environment advances again.
#[derive(Debug)]
pub struct EnvClock {
    env: Arc<dyn regolith::Env>,
    last: AtomicU64,
}

impl EnvClock {
    /// `None` when `env` has no monotonic clock.
    pub fn new(env: Arc<dyn regolith::Env>) -> Option<EnvClock> {
        let first = env.now_micros()?;
        Some(EnvClock {
            env,
            last: AtomicU64::new(first),
        })
    }
}

impl Clock for EnvClock {
    fn now_micros(&self) -> u64 {
        // Only the tick is shared; it does not publish other state.
        match self.env.now_micros() {
            Some(tick) => self.last.fetch_max(tick, Ordering::Relaxed).max(tick),
            None => self.last.load(Ordering::Relaxed),
        }
    }
}

/// The platform clock, where the target has one.
pub(crate) fn platform() -> Option<Arc<dyn Clock>> {
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    {
        Some(Arc::new(StdClock::new()))
    }
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    {
        None
    }
}

/// A clock a test moves by hand.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct ManualClock(std::sync::atomic::AtomicU64);

#[cfg(test)]
impl ManualClock {
    pub(crate) fn advance(&self, micros: u64) {
        self.0
            .fetch_add(micros, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(test)]
impl Clock for ManualClock {
    fn now_micros(&self) -> u64 {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    #[test]
    fn the_std_clock_never_goes_back() {
        let clock = StdClock::new();
        let a = clock.now_micros();
        assert!(clock.now_micros() >= a);
    }

    #[test]
    #[mantra_macros::req_test("defra.node_options.env_clock")]
    fn an_env_clock_holds_its_last_reading_until_the_env_catches_up() {
        use std::future::Future;
        use std::pin::Pin;
        use std::task::{Context, Waker};
        use std::time::Duration;

        let env = Arc::new(regolith::MemEnv::new());
        env.set_clocks(Some(3), None);
        let clock = Arc::new(EnvClock::new(env.clone()).unwrap());
        env.set_clocks(None, None);
        assert_eq!(clock.now_micros(), 3);
        assert!(EnvClock::new(env.clone()).is_none());
        env.set_clocks(Some(5), None);
        assert_eq!(clock.now_micros(), 5);
        let mut config = crate::Config::unplaced(1);
        config.clock = Some(clock.clone());
        let (_pool, _driver) = crate::Pool::driven(config, Waker::noop().clone()).unwrap();
        let mut timer = crate::sleep(Duration::from_micros(1)).unwrap();
        let mut cx = Context::from_waker(Waker::noop());
        for reading in [None, Some(2), Some(5)] {
            env.set_clocks(reading, None);
            assert_eq!(clock.now_micros(), 5);
            assert!(Pin::new(&mut timer).poll(&mut cx).is_pending());
        }
        env.set_clocks(Some(8), None);
        assert_eq!(clock.now_micros(), 8);
        assert!(Pin::new(&mut timer).poll(&mut cx).is_ready());
    }
    #[test]
    fn an_env_clock_needs_an_env_with_a_clock() {
        let env = Arc::new(regolith::MemEnv::new());
        let clock = EnvClock::new(env.clone()).unwrap();
        env.advance_micros(5);
        assert_eq!(clock.now_micros(), 5);
        env.set_clocks(None, None);
        assert!(EnvClock::new(env).is_none());
    }
}
