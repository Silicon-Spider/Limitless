//! Measuring time.
//!
//! Everywhere but in the browser this is `std::time::Instant` itself. The target
//! `wasm32-unknown-unknown`, however, has no operating system to ask for the
//! time, and std's version panics there. So whoever loads the engine has to
//! supply a clock: the imported function `limitless.now`, which returns
//! milliseconds since some fixed moment. `performance.now()` is made for that.

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub use std::time::Instant;

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub use imported::Instant;

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod imported {
    use std::time::Duration;

    #[link(wasm_import_module = "limitless")]
    unsafe extern "C" {
        safe fn now() -> f64;
    }

    /// Stand-in for [`std::time::Instant`] with the operations the engine needs.
    #[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
    pub struct Instant {
        milliseconds: f64,
    }

    impl Instant {
        pub fn now() -> Instant {
            Instant {
                milliseconds: now(),
            }
        }

        pub fn elapsed(&self) -> Duration {
            // The conversion to an integer turns negative values into zero, so
            // a clock that is set back does no harm.
            Duration::from_nanos(((now() - self.milliseconds) * 1e6) as u64)
        }
    }
}
