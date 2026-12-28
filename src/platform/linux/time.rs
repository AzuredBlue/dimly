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

/// Runs `changed` on the event loop when the clock is set, and when daylight saving starts or ends.
pub fn watch(changed: fn()) {
    std::thread::spawn(move || {
        // SAFETY: plain calls on a descriptor only this thread has.
        let timer = unsafe { libc::timerfd_create(libc::CLOCK_REALTIME, libc::TFD_CLOEXEC) };
        if timer < 0 {
            return;
        }
        loop {
            let now = unsafe { libc::time(std::ptr::null_mut()) };
            let next = next_change(now);
            let mut at: libc::itimerspec = unsafe { std::mem::zeroed() };
            at.it_value.tv_sec = next;
            let flags = libc::TFD_TIMER_ABSTIME | libc::TFD_TIMER_CANCEL_ON_SET;
            let mut expirations = 0u64;
            let read = unsafe {
                libc::timerfd_settime(timer, flags, &at, std::ptr::null_mut());
                libc::read(timer, (&raw mut expirations).cast(), 8)
            };
            if read < 0 {
                // What the clock being set does.
                if std::io::Error::last_os_error().raw_os_error() != Some(libc::ECANCELED) {
                    return;
                }
            } else if offset(next) == offset(now) {
                continue;
            }
            crate::defer(changed);
        }
    });
}

/// When the offset from UTC next changes, or a day from now to look again, in seconds.
fn next_change(now: i64) -> i64 {
    let current = offset(now);
    let minutes = (1..=24 * 60).map(|m| (now.div_euclid(60) + m) * 60);
    let mut changes = minutes.filter(|&t| local_offset(t) != current);
    changes.next().unwrap_or(now + 24 * 60 * 60)
}

/// How far local time is ahead of UTC at a time, all in seconds.
fn offset(utc: i64) -> Option<i64> {
    // Refresh once per conversion or scan, not once per minute of the scan.
    unsafe { tzset() };
    local_offset(utc)
}

fn local_offset(utc: i64) -> Option<i64> {
    // SAFETY: a zeroed tm is valid, and localtime_r fills it.
    unsafe {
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
        crate::tests::set_time_zone();
        let hours = |utc: i64| (super::to_local(utc * 1000).unwrap() / 1000 - utc) / 3600;
        // Around 29 March and 25 October 2026, 01:00 UTC.
        assert_eq!(hours(1_774_745_999), 1);
        assert_eq!(hours(1_774_746_000), 2);
        assert_eq!(hours(1_792_889_999), 2);
        assert_eq!(hours(1_792_890_000), 1);
        assert_eq!(super::to_local(1_500), Some(3_601_500));
        assert_eq!(super::next_change(1_774_700_001), 1_774_746_000);
        assert_eq!(super::next_change(1_774_746_000), 1_774_832_400);
    }
}
