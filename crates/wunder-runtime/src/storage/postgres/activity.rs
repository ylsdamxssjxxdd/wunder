//! `width_bucket` uses these application-local day starts as absolute epochs.
//! No dependence on the SQL session TimeZone or on a fixed (DST-unsafe) offset.
use chrono::{Local, NaiveDate, TimeZone};
use wunder_core::activity::day_start;

pub(super) struct ActivityCalendar {
    pub starts: Vec<f64>,
    labels: Vec<NaiveDate>,
    pub end: f64,
}

impl ActivityCalendar {
    pub fn new(since: f64) -> anyhow::Result<Self> {
        let first = Local
            .timestamp_opt(since as i64, 0)
            .single()
            .ok_or_else(|| anyhow::anyhow!("invalid activity timestamp"))?
            .date_naive();
        Self::in_zone(&Local, first, Local::now().date_naive())
    }

    fn in_zone<T: TimeZone>(zone: &T, mut day: NaiveDate, last: NaiveDate) -> anyhow::Result<Self> {
        let mut starts = Vec::new();
        let mut labels = Vec::new();
        loop {
            if let Some(at) = day_start(zone, day) {
                if day > last {
                    return Ok(Self {
                        starts,
                        labels,
                        end: at as f64,
                    });
                }
                starts.push(at as f64);
                labels.push(day);
            }
            day = day
                .succ_opt()
                .ok_or_else(|| anyhow::anyhow!("invalid activity window"))?;
        }
    }

    pub fn label(&self, bucket: i32) -> Option<String> {
        self.labels
            .get(usize::try_from(bucket).ok()?.checked_sub(1)?)
            .map(ToString::to_string)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::{America::New_York, Asia::Shanghai};

    #[test]
    fn activity_calendar_uses_host_midnight_and_dst_not_the_sql_session() {
        let first = NaiveDate::from_ymd_opt(2026, 3, 8).unwrap();
        let local = ActivityCalendar::in_zone(&New_York, first, first.succ_opt().unwrap()).unwrap();
        assert_eq!(local.starts[1] - local.starts[0], 23.0 * 3600.0);
        assert_eq!(local.label(2).as_deref(), Some("2026-03-09"));
        assert_eq!(local.label(0), None);
        let east = ActivityCalendar::in_zone(&Shanghai, first, first).unwrap();
        let just_after = chrono::Utc
            .with_ymd_and_hms(2026, 3, 7, 16, 30, 0)
            .unwrap()
            .timestamp();
        assert_eq!(east.starts[0], (just_after - 1800) as f64);
        assert_eq!(east.label(1).as_deref(), Some("2026-03-08"));
    }
}
