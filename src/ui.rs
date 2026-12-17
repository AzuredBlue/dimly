use slint::winit_030::{WinitWindowAccessor, winit};
use slint::{ComponentHandle, PhysicalPosition, PlatformError};
use std::cell::Cell;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWM_TIMING_INFO, DwmFlush, DwmGetCompositionTimingInfo};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::Memory::{
    SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::Ime::ImmDisableIME;
use windows::Win32::UI::WindowsAndMessaging::{
    IsWindowVisible, SPI_GETCLIENTAREAANIMATION, SWP_NOACTIVATE, SWP_NOREDRAW, SWP_NOSIZE,
    SWP_NOZORDER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetWindowPos, SystemParametersInfoW,
};

slint::include_modules!();

thread_local! {
    // The attributes hook runs while a component is constructed, before its title is known.
    static CREATING_POPUP: Cell<bool> = const { Cell::new(false) };
    static MATERIAL: Cell<bool> = const { Cell::new(false) };
    static TRIM: slint::Timer = slint::Timer::default();
}

/// Before the first window: input methods load Windows' text-input stack (~3 MB that stays) the
/// first time a window takes focus, as the flyout does. City search is in Latin script; display
/// names can be pasted.
pub fn disable_input_methods() {
    let _ = unsafe { ImmDisableIME(0) };
}

pub fn init() {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("skia-software".into())
        .with_winit_window_attributes_hook(|a| {
            use winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
            if !CREATING_POPUP.get() {
                return a;
            }
            // Popups are shown without activation: the OSD never takes it, and the flyout appears
            // at once, as activating it while the shell is still handling the tray click can stall
            // for ~100 ms, so it is activated afterwards.
            a.with_skip_taskbar(true)
                .with_resizable(false)
                .with_corner_preference(CornerPreference::Round)
                .with_window_level(winit::window::WindowLevel::AlwaysOnTop)
                .with_active(false)
        })
        .select()
        .unwrap();
}

pub fn new_popup<T: ComponentHandle>(new: fn() -> Result<T, PlatformError>) -> T {
    CREATING_POPUP.set(true);
    let ui = new().unwrap();
    CREATING_POPUP.set(false);
    ui
}

/// Applies the chosen look to a window's `Style`.
pub fn style(style: Style) {
    style.set_material(MATERIAL.get());
    style.set_seed(accent());
}

pub fn set_material(on: bool) {
    MATERIAL.set(on);
}

fn accent() -> slint::Color {
    let (mut abgr, mut len) = (0u32, size_of::<u32>() as u32);
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            windows::core::w!(r"Software\Microsoft\Windows\DWM"),
            windows::core::w!("AccentColor"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut abgr).cast()),
            Some(&mut len),
        )
    };
    if read.is_err() {
        return slint::Color::from_rgb_u8(0, 0x78, 0xd4);
    }
    let [r, g, b, _] = abgr.to_le_bytes();
    slint::Color::from_rgb_u8(r, g, b)
}

/// Gives Dimly's memory pages back to Windows once nothing is shown; they return when used.
pub fn trim_soon() {
    TRIM.with(|t| {
        t.start(slint::TimerMode::SingleShot, Duration::from_secs(3), || {
            if crate::flyout::is_open() || crate::osd::is_open() || crate::settings::is_open() {
                return;
            }
            let flags = SETPROCESSWORKINGSETSIZEEX_FLAGS(0);
            let _ = unsafe {
                SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, flags)
            };
            #[cfg(feature = "trace")]
            crate::trace::event("trimmed");
        })
    });
}

pub fn hwnd(window: &slint::Window) -> Option<HWND> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    window
        .with_winit_window(|w| match w.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as _)),
            _ => None,
        })
        .flatten()
}

#[derive(Default)]
pub struct Animation(Arc<AtomicBool>);

impl Animation {
    pub fn stop(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub fn reveal<T: ComponentHandle + 'static>(
    ui: &T,
    position: PhysicalPosition,
    offset: (i32, i32),
) -> Animation {
    let mut enabled = windows::core::BOOL(0);
    let animations = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut windows::core::BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok()
        && enabled.as_bool();
    let animation = Animation::default();
    if !animations {
        ui.window().set_position(position);
        return animation;
    }
    let at = move |fraction: f32| {
        PhysicalPosition::new(
            position.x + (offset.0 as f32 * fraction).round() as i32,
            position.y + (offset.1 as f32 * fraction).round() as i32,
        )
    };
    ui.window().set_position(at(1.));
    let weak = ui.as_weak();
    let stopped = animation.0.clone();
    slint::Timer::single_shot(Duration::ZERO, move || {
        if stopped.load(Ordering::Relaxed) {
            return;
        }
        let Some(hwnd) = weak.upgrade().and_then(|ui| hwnd(ui.window())) else {
            return;
        };
        let hwnd = hwnd.0 as isize;
        std::thread::spawn(move || {
            let hwnd = HWND(hwnd as _);
            for _ in 0..100 {
                if unsafe { IsWindowVisible(hwnd) }.as_bool() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            // Two round trips to the UI thread: its first frame and activation are done.
            for _ in 0..2 {
                let (tx, rx) = std::sync::mpsc::channel();
                if slint::invoke_from_event_loop(move || {
                    let _ = tx.send(());
                })
                .is_err()
                {
                    return;
                }
                let _ = rx.recv_timeout(Duration::from_millis(200));
            }
            let _ = unsafe { DwmFlush() };
            // Synchronous and without a repaint: each move is on screen before the next one.
            let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW;
            let mut previous = at(1.);
            let length = 0.18;
            // Exactly one refresh per composed frame, so steps shrink evenly at any rate and a stall pauses instead of jumping.
            let frame = refresh_period().unwrap_or(1. / 60.);
            let mut elapsed = 0.;
            while !stopped.load(Ordering::Relaxed) {
                if unsafe { DwmFlush() }.is_err() {
                    std::thread::sleep(Duration::from_secs_f32(frame));
                }
                elapsed += frame;
                // Decelerating, so the window moves from its first visible frame.
                let next = at((1. - elapsed / length).max(0.).powi(3));
                if next != previous {
                    if unsafe { SetWindowPos(hwnd, None, next.x, next.y, 0, 0, flags) }.is_err() {
                        break;
                    }
                    #[cfg(feature = "trace")]
                    crate::trace::event(&format!("slide x={} y={}", next.x, next.y));
                    previous = next;
                }
                if next == position {
                    break;
                }
            }
        });
    });
    animation
}

fn refresh_period() -> Option<f32> {
    let mut info = DWM_TIMING_INFO {
        cbSize: size_of::<DWM_TIMING_INFO>() as u32,
        ..Default::default()
    };
    unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut info) }.ok()?;
    let rate = info.rateRefresh;
    (rate.uiNumerator > 0).then(|| rate.uiDenominator as f32 / rate.uiNumerator as f32)
}

/// The work area and DPI scale of the monitor holding the tray icon.
pub fn work_area(anchor: Option<RECT>) -> (RECT, f32) {
    let pt = anchor.map_or(POINT::default(), |r| POINT {
        x: r.left,
        y: r.top,
    });
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (mut dpi, mut unused) = (96, 0);
    unsafe {
        let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
        let _ = GetMonitorInfoW(monitor, &mut mi);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut unused);
    }
    (mi.rcWork, dpi as f32 / 96.0)
}
