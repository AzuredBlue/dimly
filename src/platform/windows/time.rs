use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Time::{
    FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx,
};

/// From 1601, where Windows counts from, to 1970, in milliseconds.
const TO_1970: i64 = 134_774 * 24 * 60 * 60_000;

/// Local wall clock time in milliseconds since 1970.
pub fn now() -> i64 {
    wall_time(unsafe { GetLocalTime() })
}

/// The local wall clock time at a UTC time, both in milliseconds since 1970.
pub fn to_local(utc: i64) -> Option<i64> {
    let ticks = utc.checked_add(TO_1970)?.checked_mul(10_000)?;
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&file, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local).ok()?;
    }
    Some(wall_time(local))
}

fn wall_time(local: SYSTEMTIME) -> i64 {
    let mut t = FILETIME::default();
    let _ = unsafe { SystemTimeToFileTime(&local, &mut t) };
    ((t.dwHighDateTime as i64) << 32 | t.dwLowDateTime as i64) / 10_000 - TO_1970
}
