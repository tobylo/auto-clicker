//! The local time, which names recordings (#142).

use std::ptr::null;

use auto_clicker_core::recording::LocalTime;
use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::System::SystemInformation::GetSystemTime;
use windows_sys::Win32::System::Time::{SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime};

/// File time's ticks in a second: it counts in 100 ns.
const TICKS_PER_SECOND: i64 = 10_000_000;

/// The time now in the user's time zone, with its offset from UTC: one
/// reading of the clock in UTC, turned into local time, so the two always
/// name the same moment. `None` when Windows cannot say.
#[allow(unsafe_code)]
pub fn local_time() -> Option<LocalTime> {
    let mut utc = SYSTEMTIME::default();
    // SAFETY: `utc` is a live, writable `SYSTEMTIME` for the call to fill.
    unsafe { GetSystemTime(&mut utc) };
    let mut local = SYSTEMTIME::default();
    // SAFETY: a null zone is the one in use; both times are live for the
    // call, which reads `utc` and fills `local`.
    if unsafe { SystemTimeToTzSpecificLocalTime(null(), &utc, &mut local) } == 0 {
        return None;
    }
    let offset = offset_seconds(&local, &utc)?;
    Some(LocalTime {
        year: i64::from(local.wYear),
        month: u32::from(local.wMonth),
        day: u32::from(local.wDay),
        hour: u32::from(local.wHour),
        minute: u32::from(local.wMinute),
        second: u32::from(local.wSecond),
        millis: u32::from(local.wMilliseconds),
        offset_seconds: offset,
    })
}

/// How far `local` is ahead of `utc`, in whole seconds.
fn offset_seconds(local: &SYSTEMTIME, utc: &SYSTEMTIME) -> Option<i64> {
    Some(ticks(local)?.checked_sub(ticks(utc)?)? / TICKS_PER_SECOND)
}

/// `time` in file time's ticks.
#[allow(unsafe_code)]
fn ticks(time: &SYSTEMTIME) -> Option<i64> {
    let mut file = FILETIME::default();
    // SAFETY: both live for the call, which reads `time` and fills `file`.
    if unsafe { SystemTimeToFileTime(time, &mut file) } == 0 {
        return None;
    }
    let ticks = u64::from(file.dwHighDateTime) << 32 | u64::from(file.dwLowDateTime);
    i64::try_from(ticks).ok()
}

#[cfg(test)]
mod tests {
    use auto_clicker_core::recording::Created;

    use super::*;

    /// January `day` of `year`, at `hour`, `minute` and `second`.
    fn time(year: u16, day: u16, (hour, minute, second): (u16, u16, u16)) -> SYSTEMTIME {
        SYSTEMTIME {
            wYear: year,
            wMonth: 1,
            wDay: day,
            wHour: hour,
            wMinute: minute,
            wSecond: second,
            ..SYSTEMTIME::default()
        }
    }

    #[test]
    fn a_time_is_counted_in_100_ns_from_1601_and_the_offset_in_seconds() {
        assert_eq!(ticks(&time(1601, 1, (0, 0, 1))), Some(TICKS_PER_SECOND));
        // Past 32 bits of ticks, the high half counts.
        assert_eq!(
            ticks(&time(1601, 2, (0, 0, 0))),
            Some(86_400 * TICKS_PER_SECOND)
        );
        let utc = time(2026, 30, (7, 0, 0));
        assert_eq!(offset_seconds(&time(2026, 30, (8, 0, 0)), &utc), Some(3600));
        assert_eq!(
            offset_seconds(&time(2026, 30, (1, 30, 0)), &utc),
            Some(-19_800)
        );
        assert_eq!(offset_seconds(&utc, &utc), Some(0));
        // A time Windows cannot count is no offset.
        assert_eq!(offset_seconds(&time(2026, 32, (0, 0, 0)), &utc), None);
    }

    #[test]
    fn the_local_time_names_a_recording_with_an_offset_under_a_day() {
        let now = local_time().unwrap();
        assert!(now.offset_seconds.abs() < 24 * 3600, "{now:?}");
        assert!(Created::new(now).is_some(), "{now:?}");
    }
}
