use super::tray::{TRAY, Tray};
use crate::{App, with_app};
use slint::TimerMode;
use std::time::Duration;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::Input::{
    RAWINPUTDEVICE, RIDEV_INPUTSINK, RIDEV_REMOVE, RegisterRawInputDevices,
};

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

/// Stops waiting for the input that ends the dimming.
pub fn stop() {
    listen(false);
}

impl App {
    /// Dims the displays once there has been no input for the set time; from now on if `reset`.
    pub fn check_idle(&mut self, reset: bool) {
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
        let elapsed = if !reset && crate::idle::testing() {
            delay
        } else {
            elapsed
        };
        if elapsed >= delay {
            let generation = self.idle.generation;
            std::thread::spawn(move || {
                let active = crate::idle::playing();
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
        let wait = if crate::idle::testing() { 500 } else { wait };
        self.idle.timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(wait.into()),
            || with_app(|a| a.check_idle(false)),
        );
    }
}

pub fn playing() -> bool {
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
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
        // A player that fails to answer does not hide the others.
        let status = session.GetPlaybackInfo().and_then(|i| i.PlaybackStatus());
        if status.is_ok_and(|s| s == Status::Playing) {
            return Ok(true);
        }
    }
    Ok(false)
}
