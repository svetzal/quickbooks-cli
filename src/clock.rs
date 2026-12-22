use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::http::Pending;

/// Time is a boundary, so tests can choose it and never wait for it.
pub trait Clock {
    /// Seconds since 1970-01-01 UTC.
    fn now(&self) -> u64;
    fn sleep(&self, duration: Duration) -> Pending<'_, ()>;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs())
    }

    fn sleep(&self, duration: Duration) -> Pending<'_, ()> {
        Box::pin(tokio::time::sleep(duration))
    }
}

/// `2026-12-29 18:05 UTC`, for people.
pub fn display_time(seconds: u64) -> String {
    let (date, hour, minute, _) = calendar(seconds);
    format!("{date} {hour:02}:{minute:02} UTC")
}

/// `2026-12-29T18:05:09Z`, for machine output.
pub fn iso_time(seconds: u64) -> String {
    let (date, hour, minute, second) = calendar(seconds);
    format!("{date}T{hour:02}:{minute:02}:{second:02}Z")
}

fn calendar(seconds: u64) -> (String, u64, u64, u64) {
    let time = seconds % 86_400;
    // Proleptic Gregorian date from a day count, with years starting in March
    // so that the leap day falls at the end of a year.
    let days = seconds / 86_400 + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (
        format!("{year:04}-{month:02}-{day:02}"),
        time / 3_600,
        time % 3_600 / 60,
        time % 60,
    )
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    pub struct FakeClock {
        pub time: Cell<u64>,
        pub sleeps: RefCell<Vec<Duration>>,
    }

    impl FakeClock {
        pub fn at(time: u64) -> Self {
            Self {
                time: Cell::new(time),
                sleeps: RefCell::default(),
            }
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> u64 {
            self.time.get()
        }

        fn sleep(&self, duration: Duration) -> Pending<'_, ()> {
            self.sleeps.borrow_mut().push(duration);
            Box::pin(std::future::ready(()))
        }
    }

    #[test]
    fn unix_seconds_become_calendar_times() {
        for (seconds, expected) in [
            (0, "1970-01-01T00:00:00Z"),
            (951_782_399, "2000-02-28T23:59:59Z"),
            (951_782_400, "2000-02-29T00:00:00Z"),
            (1_709_251_200, "2024-03-01T00:00:00Z"),
            (1_798_761_599, "2026-12-31T23:59:59Z"),
        ] {
            assert_eq!(iso_time(seconds), expected);
        }
        assert_eq!(display_time(1_798_761_599), "2026-12-31 23:59 UTC");
    }
}
