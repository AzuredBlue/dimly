use crate::display::{Brightness, Controls};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// Posted to the notify window: wparam = the worker's key, lparam = percent, or -1 on failure.
pub const WM_BRIGHTNESS: u32 = WM_APP + 2;
/// Posted to the notify window when `controls` has a reply: wparam = the worker's key.
pub const WM_CONTROLS: u32 = WM_APP + 6;

const ATTEMPTS: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_millis(50);

#[derive(Default)]
struct Pending {
    set: Option<u32>,
    refresh: bool,
    read_controls: bool,
    /// Latest value per control code.
    set_controls: Vec<(u8, u32)>,
    controls: Option<Controls>,
    quit: bool,
    /// Set while a request is unanswered: when it was made, or when the call for it began.
    busy_since: Option<Instant>,
}

type Shared = Arc<(Mutex<Pending>, Condvar)>;

pub struct Worker {
    shared: Shared,
}

impl Worker {
    pub fn spawn(id: usize, mut backend: Box<dyn Brightness>, notify: HWND) -> Self {
        let shared: Shared = Arc::default();
        *shared.0.lock().unwrap() = Pending {
            refresh: true,
            busy_since: Some(Instant::now()),
            ..Default::default()
        };
        let s = shared.clone();
        let notify = notify.0 as isize;
        std::thread::spawn(move || {
            while let Some(job) = next(&s) {
                let set = match job {
                    Job::Brightness(set) => set,
                    Job::SetControl(code, value) => {
                        let _ = retry(|| backend.set_control(code, value));
                        continue;
                    }
                    Job::Controls => {
                        let controls = backend.controls().unwrap_or_default();
                        s.0.lock().unwrap().controls = Some(controls);
                        post(notify, WM_CONTROLS, id, 0);
                        continue;
                    }
                };
                let result = match set {
                    Some(v) => retry(|| backend.set(v)).map(|_| v),
                    None => retry(|| backend.get()),
                };
                let mut p = s.0.lock().unwrap();
                p.busy_since = (p.set.is_some() || p.refresh).then(Instant::now);
                // A reply that finished after a newer set was queued is stale.
                if p.set.is_some() {
                    continue;
                }
                post(notify, WM_BRIGHTNESS, id, result.map_or(-1, |v| v as isize));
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

    /// Reads contrast, volume and the inputs; the reply is taken with `take_controls`.
    pub fn read_controls(&self) {
        self.request(|p| p.read_controls = true);
    }

    pub fn take_controls(&self) -> Option<Controls> {
        self.shared.0.lock().unwrap().controls.take()
    }

    pub fn set_control(&self, code: u8, value: u32) {
        self.request(|p| {
            p.set_controls.retain(|c| c.0 != code);
            p.set_controls.push((code, value));
        });
    }

    /// How long the current call, or a request still waiting for one, has been outstanding.
    pub fn busy_for(&self) -> Option<Duration> {
        Some(self.shared.0.lock().unwrap().busy_since?.elapsed())
    }

    fn update(&self, f: impl FnOnce(&mut Pending)) {
        self.request(|p| {
            f(p);
            p.busy_since.get_or_insert_with(Instant::now);
        });
    }

    /// Without marking the display busy: only brightness calls tell whether it answers.
    fn request(&self, f: impl FnOnce(&mut Pending)) {
        f(&mut self.shared.0.lock().unwrap());
        self.shared.1.notify_one();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.update(|p| p.quit = true);
    }
}

enum Job {
    /// Sets the brightness, or reads it if `None`.
    Brightness(Option<u32>),
    SetControl(u8, u32),
    Controls,
}

/// Blocks until there is work, brightness first. `None` means quit.
fn next(s: &Shared) -> Option<Job> {
    let (m, cv) = &**s;
    let mut p = cv
        .wait_while(m.lock().unwrap(), |p| {
            p.set.is_none()
                && !p.refresh
                && !p.quit
                && !p.read_controls
                && p.set_controls.is_empty()
        })
        .unwrap();
    if p.quit {
        return None;
    }
    if p.set.is_some() || p.refresh {
        p.refresh = false;
        return Some(Job::Brightness(p.set.take()));
    }
    if !p.set_controls.is_empty() {
        let (code, value) = p.set_controls.remove(0);
        return Some(Job::SetControl(code, value));
    }
    p.read_controls = false;
    Some(Job::Controls)
}

fn post(notify: isize, msg: u32, id: usize, value: isize) {
    let _ = unsafe { PostMessageW(Some(HWND(notify as _)), msg, WPARAM(id), LPARAM(value)) };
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
