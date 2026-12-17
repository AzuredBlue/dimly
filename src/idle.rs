use crate::{App, TRAY, Tray, with_app};
use slint::{Timer, TimerMode};
use std::time::Duration;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::Input::{
    RAWINPUTDEVICE, RIDEV_INPUTSINK, RIDEV_REMOVE, RegisterRawInputDevices,
};

#[derive(Default)]
pub struct Idle {
    timer: Timer,
    generation: u64,
    pub dimmed: bool,
}

// Only request a wake notification while dimmed. No input contents are read.
fn listen(on: bool) -> bool {
    let target = if on {
        let Some(hwnd) = TRAY.with_borrow(|t| t.as_ref().map(Tray::hwnd)) else {
            return false;
        };
        hwnd
    } else {
        Default::default()
    };
    let devices = [2, 6].map(|usage| RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: usage,
        dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE },
        hwndTarget: target,
    });
    unsafe { RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32).is_ok() }
}

impl App {
    pub fn reset_idle(&mut self) {
        self.idle.generation += 1;
        self.idle.timer.stop();
        if self.idle.dimmed {
            listen(false);
            self.dim(false);
        }
        if self.config.idle_on {
            self.check_idle(true);
        }
    }

    fn check_idle(&mut self, reset: bool) {
        let delay = self.config.idle_minutes * 60_000;
        let mut last = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            ..Default::default()
        };
        let elapsed = if !reset && unsafe { GetLastInputInfo(&mut last) }.as_bool() {
            unsafe { GetTickCount() }.wrapping_sub(last.dwTime)
        } else {
            0
        };
        #[cfg(feature = "trace")]
        let elapsed = if !reset && testing() { delay } else { elapsed };
        if elapsed >= delay {
            let generation = self.idle.generation;
            std::thread::spawn(move || {
                let active = playing();
                let _ = slint::invoke_from_event_loop(move || {
                    with_app(|a| {
                        if a.idle.generation != generation {
                            return;
                        }
                        #[cfg(feature = "trace")]
                        crate::trace::event(&format!("playback {active}"));
                        if active || !listen(true) {
                            a.reset_idle();
                            return;
                        }
                        let mut current = last;
                        if unsafe { GetLastInputInfo(&mut current) }.as_bool()
                            && current.dwTime == last.dwTime
                        {
                            a.dim(true);
                        } else {
                            listen(false);
                            a.reset_idle();
                        }
                    })
                });
            });
            return;
        }
        let wait = delay - elapsed;
        #[cfg(feature = "trace")]
        let wait = if testing() { 500 } else { wait };
        self.idle.timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(wait.into()),
            || with_app(|a| a.check_idle(false)),
        );
    }

    fn dim(&mut self, on: bool) {
        self.idle.dimmed = on;
        for i in 0..self.entries.len() {
            if let Some(value) = self.entries[i].value
                && !self.prefs(i).hidden
                && value > self.config.idle_level
            {
                self.set(i, value);
            }
        }
        #[cfg(feature = "trace")]
        crate::trace::event(&format!("dimmed {on}"));
    }

    // Keep scheduled slider values separate from the temporary hardware cap.
    pub fn output(&self, i: usize, value: u32) -> u32 {
        let p = self.prefs(i);
        let value = match self.held(i) {
            Some(level) if !p.hidden => level,
            _ => value,
        };
        let v = if self.idle.dimmed && !p.hidden {
            value.min(self.config.idle_level)
        } else {
            value
        };
        p.monitor_value(v)
    }
}

pub fn bind(ui: &crate::ui::SettingsWindow) {
    with_app(|a| {
        ui.set_idle_on(a.config.idle_on);
        ui.set_idle_minutes(a.config.idle_minutes as i32);
        ui.set_idle_level(a.config.idle_level as i32);
    });
    ui.on_idle_changed(|on, minutes, level| {
        with_app(|a| {
            if a.idle.dimmed {
                a.reset_idle();
            }
            a.config.idle_on = on;
            a.config.idle_minutes = minutes.clamp(1, 120) as u32;
            a.config.idle_level = level.clamp(0, 100) as u32;
            a.config.save();
            a.reset_idle();
        })
    });
}

#[cfg(feature = "trace")]
fn testing() -> bool {
    std::env::var_os("DIMLY_FAKE_DISPLAYS").is_some()
        && std::env::var_os("DIMLY_TEST_IDLE").is_some()
}

fn playing() -> bool {
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
    #[cfg(feature = "trace")]
    if testing()
        && let Ok(mock) = std::env::var("DIMLY_TEST_PLAYBACK")
    {
        return mock == "1";
    }
    unsafe {
        if RoInitialize(RO_INIT_MULTITHREADED).is_err() {
            return true;
        }
        let busy = audio_active().unwrap_or(true) || media_active().unwrap_or(false);
        RoUninitialize();
        busy
    }
}

// Check every playback device, including headphones and non-default outputs.
fn audio_active() -> windows::core::Result<bool> {
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
    unsafe {
        let api: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = api.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..devices.GetCount()? {
            let manager: IAudioSessionManager2 = devices.Item(i)?.Activate(CLSCTX_ALL, None)?;
            let sessions = manager.GetSessionEnumerator()?;
            for j in 0..sessions.GetCount()? {
                if sessions.GetSession(j)?.GetState()? == AudioSessionStateActive {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

fn media_active() -> windows::core::Result<bool> {
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };
    let sessions = Manager::RequestAsync()?.join()?.GetSessions()?;
    for session in sessions {
        if session.GetPlaybackInfo()?.PlaybackStatus()? == Status::Playing {
            return Ok(true);
        }
    }
    Ok(false)
}
