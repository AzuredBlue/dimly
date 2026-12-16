use crate::display::Brightness;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// Posted to the notify window: wparam = display index, lparam = percent, or -1 on failure.
pub const WM_BRIGHTNESS: u32 = WM_APP + 2;

const ATTEMPTS: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_millis(50);

#[derive(Default)]
struct Pending {
    set: Option<u32>,
    refresh: bool,
    quit: bool,
}

type Shared = Arc<(Mutex<Pending>, Condvar)>;

pub struct Worker {
    shared: Shared,
}

impl Worker {
    pub fn spawn(id: usize, mut backend: Box<dyn Brightness>, notify: HWND) -> Self {
        let shared: Shared = Arc::default();
        shared.0.lock().unwrap().refresh = true;
        let s = shared.clone();
        let notify = notify.0 as isize;
        std::thread::spawn(move || {
            while let Some(set) = next(&s) {
                let result = match set {
                    Some(v) => retry(|| backend.set(v)).map(|_| v),
                    None => retry(|| backend.get()),
                };
                // A read that finished after a newer set was queued is stale.
                if set.is_none() && s.0.lock().unwrap().set.is_some() {
                    continue;
                }
                let value = result.map_or(-1, |v| v as isize);
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(notify as _)),
                        WM_BRIGHTNESS,
                        WPARAM(id),
                        LPARAM(value),
                    );
                }
            }
        });
        Self { shared }
    }

    /// Only the latest value is sent; a pending set supersedes a pending refresh.
    pub fn set(&self, percent: u32) {
        self.update(|p| p.set = Some(percent.min(100)));
    }

    pub fn refresh(&self) {
        self.update(|p| p.refresh = true);
    }

    fn update(&self, f: impl FnOnce(&mut Pending)) {
        f(&mut self.shared.0.lock().unwrap());
        self.shared.1.notify_one();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.update(|p| p.quit = true);
    }
}

/// Blocks until there is work. `None` means quit; `Some(None)` means read.
fn next(s: &Shared) -> Option<Option<u32>> {
    let (m, cv) = &**s;
    let mut p = cv
        .wait_while(m.lock().unwrap(), |p| {
            p.set.is_none() && !p.refresh && !p.quit
        })
        .unwrap();
    if p.quit {
        return None;
    }
    p.refresh = false;
    Some(p.set.take())
}

fn retry<T>(mut f: impl FnMut() -> windows::core::Result<T>) -> windows::core::Result<T> {
    let mut result = f();
    for _ in 1..ATTEMPTS {
        if result.is_ok() {
            break;
        }
        std::thread::sleep(RETRY_DELAY);
        result = f();
    }
    result
}
