use crate::display::{Brightness, Controls, Result};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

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
    pub fn spawn(id: usize, mut backend: Box<dyn Brightness>) -> Self {
        let shared: Shared = Arc::default();
        *shared.0.lock().unwrap() = Pending {
            refresh: true,
            busy_since: Some(Instant::now()),
            ..Default::default()
        };
        let s = shared.clone();
        std::thread::spawn(move || {
            while let Some(job) = next(&s) {
                let set = match job {
                    Job::Brightness(set) => set,
                    Job::SetControl(code, value) => {
                        let _ = retry(&s, Some(code), || backend.set_control(code, value));
                        continue;
                    }
                    Job::Controls => {
                        let controls = backend.controls().unwrap_or_default();
                        s.0.lock().unwrap().controls = Some(controls);
                        crate::defer(move || crate::on_controls(id));
                        continue;
                    }
                };
                let result = match set {
                    Some(v) => retry(&s, None, || backend.set(v)).map(|_| v),
                    None => retry(&s, None, || backend.get()),
                };
                let mut p = s.0.lock().unwrap();
                p.busy_since = (p.set.is_some() || p.refresh).then(Instant::now);
                // A reply that finished after a newer set was queued is stale.
                if p.set.is_some() {
                    continue;
                }
                let level = result.ok();
                crate::defer(move || crate::on_brightness(id, level));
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

fn retry<T>(s: &Shared, control: Option<u8>, mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let mut result = f();
    for _ in 1..ATTEMPTS {
        if result.is_ok() {
            break;
        }
        // A slow or sleeping display should not hold up the latest slider value
        // for two more attempts at a request that no longer matters.
        let (lock, wake) = &**s;
        let (pending, wait) = wake
            .wait_timeout_while(lock.lock().unwrap(), RETRY_DELAY, |p| {
                !p.quit
                    && match control {
                        Some(code) => !p.set_controls.iter().any(|c| c.0 == code),
                        None => p.set.is_none(),
                    }
            })
            .unwrap();
        if !wait.timed_out() {
            break;
        }
        drop(pending);
        result = f();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_brightness_supersedes_a_failed_call() {
        let s = Shared::default();
        let mut calls = 0;
        let result: Result<()> = retry(&s, None, || {
            calls += 1;
            s.0.lock().unwrap().set = Some(75);
            Err("monitor asleep".into())
        });
        assert!(result.is_err());
        assert_eq!(calls, 1);
        assert!(matches!(next(&s), Some(Job::Brightness(Some(75)))));
    }

    #[test]
    fn unrelated_control_does_not_cancel_retry() {
        let s = Shared::default();
        let mut calls = 0;
        retry(&s, Some(1), || {
            calls += 1;
            if calls == 1 {
                s.0.lock().unwrap().set_controls.push((2, 10));
                return Err("try again".into());
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, 2);
    }
}
