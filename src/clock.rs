//! Monotonic time in seconds, as one f64 clock shared by the whole app.

use std::sync::OnceLock;
use std::time::Instant;

static START: OnceLock<Instant> = OnceLock::new();

/// Seconds since the first call (monotonic, like Python's `time.monotonic`).
pub fn now() -> f64 {
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}
