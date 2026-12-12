use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[expect(
    clippy::disallowed_methods,
    reason = "the clock module is where the crate reads the time"
)]
pub fn now() -> Instant {
    Instant::now()
}

#[expect(
    clippy::disallowed_methods,
    reason = "the clock module is where the crate waits"
)]
pub fn pause(length: Duration) {
    std::thread::sleep(length);
}

#[expect(
    clippy::disallowed_methods,
    reason = "the clock module is where the crate reads the wall clock"
)]
fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

#[expect(
    clippy::disallowed_methods,
    reason = "the clock module is where the crate reads the wall clock"
)]
pub fn unix_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64() * 1000.0)
}

pub fn seconds_since(started: Instant) -> f64 {
    now().saturating_duration_since(started).as_secs_f64()
}

pub fn stamp() -> String {
    civil_stamp(unix_seconds())
}

pub fn civil_stamp(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let within = seconds.rem_euclid(86_400);
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}",
        within / 3600,
        within % 3600 / 60,
        within % 60
    )
}

pub fn round3(value: f64) -> f64 {
    format!("{value:.3}").parse().unwrap_or(value)
}

#[cfg(test)]
mod tests {
    use super::{civil_stamp, round3};

    #[test]
    fn stamps_read_as_utc_calendar_time() {
        assert_eq!("19700101T000000", civil_stamp(0));
        assert_eq!("20010203T040506", civil_stamp(981_173_106));
        assert_eq!("20240229T235959", civil_stamp(1_709_251_199));
    }

    #[test]
    fn durations_round_to_milliseconds_with_halves_to_even() {
        assert!((round3(1.234_49) - 1.234).abs() < f64::EPSILON);
        assert!((round3(0.062_5) - 0.062).abs() < f64::EPSILON);
        assert!((round3(12.0) - 12.0).abs() < f64::EPSILON);
    }
}
