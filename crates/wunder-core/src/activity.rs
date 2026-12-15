//! Daily activity always uses the application host's calendar, not a database session's zone.
use chrono::{Local, NaiveDate, TimeZone};

pub const DEFAULT_ACTIVITY_DAYS: i64 = 371;
pub const MAX_ACTIVITY_DAYS: i64 = 378;

/// Pick the earlier occurrence of a repeated midnight. A DST jump can also
/// skip midnight entirely, so find the first valid minute on that date.
pub fn day_start<T: TimeZone>(zone: &T, date: NaiveDate) -> Option<i64> {
    let midnight = date.and_hms_opt(0, 0, 0)?;
    (0..1440).find_map(|m| {
        zone.from_local_datetime(&(midnight + chrono::Duration::minutes(m)))
            .earliest()
            .map(|instant| instant.timestamp())
    })
}

pub fn activity_window_start(today: NaiveDate, days: i64) -> f64 {
    let days = days.clamp(1, MAX_ACTIVITY_DAYS);
    // Whole dates can be skipped when a region changes its calendar offset.
    (0..days)
        .rev()
        .find_map(|ago| {
            day_start(
                &Local,
                today.checked_sub_signed(chrono::Duration::days(ago))?,
            )
        })
        .unwrap_or(0) as f64
}
