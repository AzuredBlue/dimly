//! Notifications after which the displays may have changed or their DDC handles gone stale.
use std::cell::Cell;
use windows::Win32::Devices::Display::GUID_DEVINTERFACE_MONITOR;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Power::{POWERBROADCAST_SETTING, RegisterPowerSettingNotification};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::GUID;

const GUID_CONSOLE_DISPLAY_STATE: GUID = GUID::from_u128(0x6fe69556_704a_47a0_8f24_c28d936fda47);

thread_local! {
    static DISPLAY_OFF: Cell<bool> = const { Cell::new(false) };
}

pub fn register(hwnd: HWND) {
    let filter = DEV_BROADCAST_DEVICEINTERFACE_W {
        dbcc_size: size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32,
        dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE.0,
        dbcc_classguid: GUID_DEVINTERFACE_MONITOR,
        ..Default::default()
    };
    unsafe {
        let recipient = HANDLE(hwnd.0);
        let flags = DEVICE_NOTIFY_WINDOW_HANDLE;
        let _ = RegisterDeviceNotificationW(recipient, (&raw const filter).cast(), flags);
        let _ = RegisterPowerSettingNotification(recipient, &GUID_CONSOLE_DISPLAY_STATE, flags);
    }
}

/// Whether a message to the registered window means the displays should be enumerated again.
pub fn changed(msg: u32, wp: WPARAM, lp: LPARAM) -> bool {
    match (msg, wp.0 as u32) {
        (WM_DISPLAYCHANGE, _) | (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC) => true,
        // Volume and port arrivals are broadcast to every window as well.
        (WM_DEVICECHANGE, DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE) if lp.0 != 0 => unsafe {
            let header = &*(lp.0 as *const DEV_BROADCAST_HDR);
            header.dbch_devicetype == DBT_DEVTYP_DEVICEINTERFACE
                && (*(lp.0 as *const DEV_BROADCAST_DEVICEINTERFACE_W)).dbcc_classguid
                    == GUID_DEVINTERFACE_MONITOR
        },
        // The state is 0 off, 1 on or 2 dimmed; the current one is also sent on registration.
        (WM_POWERBROADCAST, PBT_POWERSETTINGCHANGE) if lp.0 != 0 => unsafe {
            let setting = &*(lp.0 as *const POWERBROADCAST_SETTING);
            setting.PowerSetting == GUID_CONSOLE_DISPLAY_STATE
                && DISPLAY_OFF.replace(setting.Data[0] == 0)
                && setting.Data[0] != 0
        },
        _ => false,
    }
}
