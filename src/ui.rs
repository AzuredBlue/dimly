use slint::winit_030::{WinitWindowAccessor, winit};
use slint::{ComponentHandle, PhysicalPosition, PlatformError};
use std::cell::Cell;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    IsWindowVisible, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SystemParametersInfoW,
};

slint::include_modules!();

thread_local! {
    // The attributes hook runs while a component is constructed, before its title is known.
    static CREATING_POPUP: Cell<bool> = const { Cell::new(false) };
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
    let mut previous = at(1.);
    ui.window().set_position(previous);
    let weak = ui.as_weak();
    let stopped = animation.0.clone();
    // Wait for composition off the UI thread, only during the entrance.
    slint::Timer::single_shot(Duration::ZERO, move || {
        if stopped.load(Ordering::Relaxed) {
            return;
        }
        let hwnd = weak.upgrade().and_then(|ui| hwnd(ui.window()));
        let hwnd = hwnd.map_or(0, |h| h.0 as isize);
        std::thread::spawn(move || {
            // The clock starts once the first frame is on screen, so no part of the motion is
            // spent while the window is still hidden.
            let hwnd = HWND(hwnd as _);
            for _ in 0..100 {
                if unsafe { IsWindowVisible(hwnd) }.as_bool() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            let _ = unsafe { DwmFlush() };
            let _ = unsafe { DwmFlush() };
            let start = Instant::now();
            while !stopped.load(Ordering::Relaxed) {
                let frame = Instant::now();
                if unsafe { DwmFlush() }.is_err() || frame.elapsed() < Duration::from_millis(1) {
                    std::thread::sleep(Duration::from_millis(8));
                }
                let fraction = if offset.0 != 0 {
                    let t = (start.elapsed().as_secs_f32() / 0.22).min(1.);
                    1. - t * t * (3. - 2. * t)
                } else {
                    (1. - start.elapsed().as_secs_f32() / 0.18).max(0.).powi(3)
                };
                let next = at(fraction);
                if next != previous {
                    let cancelled = stopped.clone();
                    if weak
                        .upgrade_in_event_loop(move |ui| {
                            if !cancelled.load(Ordering::Relaxed) {
                                ui.window().set_position(next);
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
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
