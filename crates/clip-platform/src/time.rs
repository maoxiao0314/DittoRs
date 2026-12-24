use jiff::{Timestamp, tz::TimeZone};

/// Resolve TZ and the host's zoneinfo rules on the preview worker.
pub fn format_local_timestamp(unix_ms: i64) -> Option<String> {
    let timestamp = Timestamp::from_millisecond(unix_ms).ok()?;
    let local = TimeZone::system().to_datetime(timestamp);
    Some(format!(
        "{} {:02}:{:02}:{:02}",
        local.date(),
        local.hour(),
        local.minute(),
        local.second()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_matches_local_calendar_at_second_precision() {
        for ms in [-1, 0, 999, 1_719_806_400_123] {
            let expected = Timestamp::from_millisecond(ms)
                .unwrap()
                .to_zoned_datetime(TimeZone::system())
                .strftime("%Y-%m-%d %H:%M:%S")
                .to_string();
            assert_eq!(format_local_timestamp(ms), Some(expected));
        }
        assert_eq!(format_local_timestamp(i64::MAX), None);
        assert_eq!(format_local_timestamp(i64::MIN), None);
    }
}
