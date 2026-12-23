use crate::platform::Rect;
use std::cell::{Cell, RefCell};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, HICON, ICONINFO, SM_CXSMICON, WM_APP,
};
use windows::core::{PCWSTR, w};

pub const WM_TRAY: u32 = WM_APP + 1;

thread_local! {
    // Kept out of APP: shell calls can dispatch incoming sent messages, so it is only borrowed shared.
    pub static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

pub fn show() {
    TRAY.set(Some(Tray::new(super::WINDOW.get())));
}

pub fn remove() {
    drop(TRAY.take());
}

/// Where the tray icon is, which popups open near.
pub fn anchor() -> Option<Rect> {
    let r = TRAY.with_borrow(|t| t.as_ref().and_then(Tray::icon_rect))?;
    Some(super::window::rect(r))
}

pub struct Tray {
    nid: NOTIFYICONDATAW,
    /// Owned. Not in `nid` so it can be replaced while the tray is only borrowed shared.
    icon: Cell<HICON>,
}

impl Tray {
    pub fn new(hwnd: HWND) -> Self {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            ..Default::default()
        };
        for (d, s) in nid.szTip.iter_mut().zip("Dimly".encode_utf16()) {
            *d = s;
        }
        let tray = Self {
            nid,
            icon: Cell::new(icon(hwnd)),
        };
        tray.add();
        tray
    }

    /// Also called when Explorer restarts.
    pub fn add(&self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &self.data());
        }
    }

    /// Redraws the icon for the current taskbar theme and DPI.
    pub fn refresh(&self) {
        let old = self.icon.replace(icon(self.nid.hWnd));
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &self.data());
            let _ = DestroyIcon(old);
        }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            hIcon: self.icon.get(),
            ..self.nid
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.nid.hWnd
    }

    pub fn icon_rect(&self) -> Option<RECT> {
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.nid.hWnd,
            uID: self.nid.uID,
            ..Default::default()
        };
        unsafe { Shell_NotifyIconGetRect(&id) }.ok()
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.nid);
            let _ = DestroyIcon(self.icon.get());
        }
    }
}

/// Whether a WM_SETTINGCHANGE is about the theme.
pub fn is_theme_change(lp: LPARAM) -> bool {
    lp.0 != 0 && unsafe { PCWSTR(lp.0 as _).as_wide() == w!("ImmersiveColorSet").as_wide() }
}

/// The brightness icon for the current taskbar theme and DPI.
fn icon(hwnd: HWND) -> HICON {
    unsafe {
        let size = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForWindow(hwnd));
        let pixels = crate::sun::sun(size, 16.0, if light_taskbar() { 0 } else { 0xFFFFFF });
        #[cfg(feature = "trace")]
        crate::trace::icon(size, &pixels);
        let color = CreateBitmap(size, size, 1, 32, Some(pixels.as_ptr().cast()));
        // Unused with an alpha channel, but required. Rows are word aligned.
        let mask_bits = vec![0u8; ((size + 15) / 16 * 2 * size) as usize];
        let mask = CreateBitmap(size, size, 1, 1, Some(mask_bits.as_ptr().cast()));
        let icon = CreateIconIndirect(&ICONINFO {
            fIcon: true.into(),
            hbmMask: mask,
            hbmColor: color,
            ..Default::default()
        });
        let _ = DeleteObject(mask.into());
        let _ = DeleteObject(color.into());
        icon.unwrap_or_default()
    }
}

fn light_taskbar() -> bool {
    let (mut value, mut len) = (0u32, size_of::<u32>() as u32);
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut len),
        )
    };
    read.is_ok() && value != 0
}
