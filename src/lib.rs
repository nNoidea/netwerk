#![forbid(unsafe_code)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::let_underscore_must_use
    )
)]

/// Canonical reverse-DNS application identifier used for D-Bus, desktop metadata, and Flatpak.
pub const APP_ID: &str = "io.github.nnoidea.Netwerk";

pub mod backend;
pub mod service;
pub mod ui;

/// Acquires a `Mutex` guard cleanly, recovering from lock poisoning without panicking.
pub(crate) fn lock_mutex<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

use std::sync::OnceLock;
use std::time::{Instant, SystemTime};

static APP_START: OnceLock<Instant> = OnceLock::new();

pub fn log_ts() -> String {
    let start = APP_START.get_or_init(Instant::now);
    let elapsed = start.elapsed();
    let now = SystemTime::now();
    let duration = now.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    let total_secs = duration.as_secs();
    let millis = duration.subsec_millis();
    let secs = total_secs % 60;
    let mins = (total_secs / 60) % 60;
    let hours = (total_secs / 3600) % 24;
    format!(
        "{:02}:{:02}:{:02}.{:03} (+{:>6.3}s)",
        hours,
        mins,
        secs,
        millis,
        elapsed.as_secs_f64()
    )
}
