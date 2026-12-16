//! User preferences, stored as tab-separated lines in %APPDATA%\Dimly\settings.txt.
//! Starting with Windows is read from and written to the registry directly.
use std::path::PathBuf;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::w;

#[derive(Default)]
pub struct Config {
    pub linked: bool,
    /// Brightness change per mouse wheel notch.
    pub step: u32,
    pub displays: Vec<DisplayPrefs>,
}

pub struct DisplayPrefs {
    pub id: String,
    /// Empty means the detected name is used.
    pub name: String,
    pub hidden: bool,
    /// Added to the linked slider for this display.
    pub offset: i32,
    /// The monitor's brightness at slider 0 and 100.
    pub min: u32,
    pub max: u32,
}

static DEFAULT_DISPLAY: DisplayPrefs = DisplayPrefs {
    id: String::new(),
    name: String::new(),
    hidden: false,
    offset: 0,
    min: 0,
    max: 100,
};

impl DisplayPrefs {
    /// Monitor brightness for a slider value.
    pub fn monitor_value(&self, value: u32) -> u32 {
        self.min + (value.min(100) * self.max.saturating_sub(self.min) + 50) / 100
    }

    /// Slider value for a monitor brightness.
    pub fn slider_value(&self, value: u32) -> u32 {
        let span = self.max.saturating_sub(self.min).max(1);
        ((value.clamp(self.min, self.max) - self.min) * 100 + span / 2) / span
    }
}

impl Config {
    pub fn load() -> Self {
        let mut config = Self {
            step: 2,
            ..Self::default()
        };
        let Ok(text) = std::fs::read_to_string(path()) else {
            return config;
        };
        for line in text.lines() {
            let mut fields = line.split('\t');
            match (fields.next(), fields.next(), fields.next()) {
                (Some("linked"), Some(value), _) => config.linked = value == "1",
                (Some("step"), Some(value), _) => {
                    config.step = value.parse().map_or(config.step, |v: u32| v.clamp(1, 25))
                }
                (Some("display"), Some(id), Some(hidden)) => {
                    let name = fields.next().unwrap_or_default().into();
                    let mut num = || fields.next().and_then(|v| v.parse().ok());
                    let (offset, min, max) = (num(), num(), num());
                    let d = &DEFAULT_DISPLAY;
                    let min: u32 = min.map_or(d.min, |v: i32| v.clamp(0, 99) as u32);
                    config.displays.push(DisplayPrefs {
                        id: id.into(),
                        name,
                        hidden: hidden == "1",
                        offset: offset.map_or(d.offset, |v| v.clamp(-100, 100)),
                        max: max.map_or(d.max, |v: i32| v.clamp(min as i32 + 1, 100) as u32),
                        min,
                    });
                }
                _ => {}
            }
        }
        config
    }

    pub fn save(&self) {
        let mut text = format!("linked\t{}\nstep\t{}\n", self.linked as u8, self.step);
        for d in &self.displays {
            if !d.hidden && d.name.is_empty() && (d.offset, d.min, d.max) == (0, 0, 100) {
                continue;
            }
            text += &format!(
                "display\t{}\t{}\t{}\t{}\t{}\t{}\n",
                d.id, d.hidden as u8, d.name, d.offset, d.min, d.max
            );
        }
        let path = path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Replaced in one step so an interrupted write never leaves a truncated file.
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(tmp, path);
        }
    }

    pub fn display(&self, id: &str) -> &DisplayPrefs {
        self.displays
            .iter()
            .find(|d| d.id == id)
            .unwrap_or(&DEFAULT_DISPLAY)
    }

    pub fn display_mut(&mut self, id: &str) -> &mut DisplayPrefs {
        match self.displays.iter().position(|d| d.id == id) {
            Some(i) => &mut self.displays[i],
            None => {
                self.displays.push(DisplayPrefs {
                    id: id.into(),
                    name: String::new(),
                    ..DEFAULT_DISPLAY
                });
                self.displays.last_mut().unwrap()
            }
        }
    }
}

fn path() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
        .join("Dimly")
        .join("settings.txt")
}

const RUN_KEY: windows::core::PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");

pub fn autostart() -> bool {
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            w!("Dimly"),
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        )
        .is_ok()
    }
}

pub fn set_autostart(on: bool) {
    unsafe {
        if !on {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("Dimly"));
            return;
        }
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let value: Vec<u16> = format!("\"{}\"", exe.display())
            .encode_utf16()
            .chain([0])
            .collect();
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            w!("Dimly"),
            REG_SZ.0,
            Some(value.as_ptr().cast()),
            (value.len() * 2) as u32,
        );
    }
}
