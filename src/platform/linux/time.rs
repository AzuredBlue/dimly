/// Local wall clock time in milliseconds since 1970.
pub fn now() -> i64 {
    let utc = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    to_local(utc).unwrap_or(utc)
}

/// The local wall clock time at a UTC time, both in milliseconds since 1970.
pub fn to_local(utc: i64) -> Option<i64> {
    let seconds = utc.div_euclid(1000);
    Some((seconds + offset(seconds)?) * 1000 + utc.rem_euclid(1000))
}

/// How far local time is ahead of UTC at a time, all in seconds.
fn offset(utc: i64) -> Option<i64> {
    // SAFETY: a zeroed tm is valid, and localtime_r fills it.
    unsafe {
        // localtime_r alone would keep using the time zone it first saw.
        tzset();
        let mut local: libc::tm = std::mem::zeroed();
        (!libc::localtime_r(&utc, &mut local).is_null()).then_some(local.tm_gmtoff)
    }
}

unsafe extern "C" {
    fn tzset();
}

#[cfg(test)]
mod tests {
    #[test]
    fn daylight_saving() {
        // The only test that uses the time zone.
        unsafe { std::env::set_var("TZ", "Europe/Berlin") };
        let hours = |utc: i64| (super::to_local(utc * 1000).unwrap() / 1000 - utc) / 3600;
        // Around 29 March and 25 October 2026, 01:00 UTC.
        assert_eq!(hours(1_774_745_999), 1);
        assert_eq!(hours(1_774_746_000), 2);
        assert_eq!(hours(1_792_889_999), 2);
        assert_eq!(hours(1_792_890_000), 1);
        assert_eq!(super::to_local(1_500), Some(3_601_500));
    }
}
