use windows::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
};

/// FILETIME counts 100 ns ticks since 1601, including dates before the Unix epoch.
pub fn format_local_timestamp(unix_ms: i64) -> Option<String> {
    let ticks = unix_ms
        .checked_add(11_644_473_600_000)?
        .checked_mul(10_000)?;
    let ticks = u64::try_from(ticks).ok()?;
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    // SAFETY: Both synchronous conversions borrow disjoint live stack values. None
    // selects the OS time zone. Each output is read only on success.
    unsafe {
        FileTimeToSystemTime(&file, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
    }
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute, local.wSecond
    ))
}

#[cfg(test)]
#[test]
fn local_calendar_handles_pre_epoch_and_rejects_overflow() {
    for (ms, seconds) in [(-1, ":59"), (0, ":00"), (1_700_000_000_000, ":20")] {
        let stamp = format_local_timestamp(ms).unwrap();
        assert_eq!(stamp.len(), 19);
        assert_eq!(&stamp[16..], seconds);
    }
    assert_eq!(format_local_timestamp(i64::MIN), None);
    assert_eq!(format_local_timestamp(i64::MAX), None);
}
