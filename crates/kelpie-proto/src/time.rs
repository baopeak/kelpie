//! Wall-clock helpers shared by the daemon and the app.

use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the Unix epoch for `time`, zero before it.
pub fn epoch_ms(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Milliseconds since the Unix epoch now.
pub fn now_ms() -> u64 {
    epoch_ms(SystemTime::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn epoch_time_is_milliseconds() {
        assert_eq!(epoch_ms(UNIX_EPOCH + Duration::from_millis(1234)), 1234);
        assert_eq!(epoch_ms(UNIX_EPOCH - Duration::from_millis(1)), 0);
    }

    #[test]
    fn now_is_plausible_epoch_milliseconds() {
        assert!(now_ms() > 1_000_000_000_000);
    }
}
