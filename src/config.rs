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
    pub invert_scroll: bool,
    /// 0 bottom center, 1 above the tray icon, 2 screen center.
    pub osd_position: u32,
    /// Material 3 Expressive instead of the Windows 11 look.
    pub material: bool,
    pub displays: Vec<DisplayPrefs>,
    pub idle_on: bool,
    pub idle_minutes: u32,
    pub idle_level: u32,
    pub city: Option<crate::solar::City>,
    pub schedule_on: bool,
    /// Minutes a fade takes to reach its point's time; one of `TRANSITIONS`.
    pub transition: u32,
    /// Sorted by time; the schedule reorders it by today's sunrise and sunset.
    pub schedule: Vec<Point>,
    pub hotkeys: Vec<Hotkey>,
    /// Brightness levels offered in the flyout, ascending; at most `MAX_PRESETS`.
    pub presets: Vec<u32>,
    /// Brightness while an app is in the foreground, by lowercase exe name.
    pub apps: Vec<(String, u32)>,
    /// Whether an app's level is for the displays of its monitor only.
    pub app_monitor_only: bool,
}

pub const MAX_PRESETS: usize = 5;

pub const SUNRISE: u32 = 1440;
pub const SUNSET: u32 = 1470;

pub const TRANSITIONS: [u32; 5] = [0, 5, 15, 30, 60];

pub struct Hotkey {
    pub action: Action,
    /// The RegisterHotKey MOD_* bit flags.
    pub modifiers: u32,
    pub vk: u32,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    Up,
    Down,
    Off,
    /// Sets every display to this level.
    Preset(u32),
}

impl Action {
    pub fn name(self) -> String {
        match self {
            Action::Up => "up".into(),
            Action::Down => "down".into(),
            Action::Off => "off".into(),
            Action::Preset(v) => format!("preset-{v}"),
        }
    }

    fn parse(name: &str) -> Option<Self> {
        match name {
            "up" => Some(Action::Up),
            "down" => Some(Action::Down),
            "off" => Some(Action::Off),
            _ => Some(Action::Preset(name.strip_prefix("preset-")?.parse().ok()?)),
        }
    }
}

pub struct Point {
    /// Minutes after midnight in half-hour steps, or SUNRISE / SUNSET.
    pub time: u32,
    /// Brightness by display id; "*" is the linked slider.
    pub values: Vec<(String, u32)>,
}

impl Point {
    /// The value for a display, falling back for one that has none of its own.
    pub fn value(&self, id: &str) -> u32 {
        let find = |id: &str| self.values.iter().find(|v| v.0 == id);
        find(id)
            .or_else(|| find("*"))
            .or(self.values.first())
            .map_or(50, |v| v.1)
    }

    pub fn set(&mut self, id: &str, value: u32) {
        match self.values.iter_mut().find(|v| v.0 == id) {
            Some(v) => v.1 = value,
            None => self.values.push((id.into(), value)),
        }
    }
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
    pub fn wheel_step(&self) -> i32 {
        let step = self.step as i32;
        if self.invert_scroll { -step } else { step }
    }

    pub fn load() -> Self {
        let mut config = Self {
            step: 2,
            idle_minutes: 5,
            idle_level: 20,
            transition: 30,
            material: true,
            app_monitor_only: true,
            ..Self::default()
        };
        let Ok(text) = std::fs::read_to_string(path()) else {
            return config;
        };
        for line in text.lines() {
            let mut fields = line.split('\t');
            match (fields.next(), fields.next(), fields.next()) {
                (Some("linked"), Some(value), _) => config.linked = value == "1",
                (Some("invert_scroll"), Some(value), _) => config.invert_scroll = value == "1",
                (Some("material"), Some(value), _) => config.material = value == "1",
                (Some("app_monitor_only"), Some(value), _) => {
                    config.app_monitor_only = value == "1"
                }
                (Some("step"), Some(value), _) => {
                    config.step = value.parse().map_or(config.step, |v: u32| v.clamp(1, 25))
                }
                (Some("osd_position" | "osd_bottom_right"), Some(value), _) => {
                    config.osd_position = value.parse().map_or(0, |v: u32| v.min(2))
                }
                (Some("idle"), Some(on), Some(minutes)) => {
                    config.idle_on = on == "1";
                    config.idle_minutes = minutes.parse::<u32>().unwrap_or(5).clamp(1, 120);
                    config.idle_level = fields
                        .next()
                        .and_then(|v| v.parse::<u32>().ok())
                        .unwrap_or(20)
                        .min(100);
                }
                (Some("preset"), Some(value), _) => {
                    if let Ok(v) = value.parse::<u32>()
                        && v <= 100
                        && !config.presets.contains(&v)
                        && config.presets.len() < MAX_PRESETS
                    {
                        config.presets.push(v);
                    }
                }
                (Some("app"), Some(exe), Some(level)) => {
                    if let Ok(level) = level.parse::<u32>() {
                        config.apps.push((exe.to_lowercase(), level.min(100)));
                    }
                }
                (Some("city"), Some(id), _) => config.city = crate::solar::find(id),
                (Some("schedule_on"), Some(value), _) => config.schedule_on = value == "1",
                (Some("transition"), Some(value), _) => {
                    if let Some(&t) = TRANSITIONS.iter().find(|t| t.to_string() == value) {
                        config.transition = t;
                    }
                }
                (Some("schedule"), Some(time), Some(id)) => {
                    let slot = match time {
                        "sunrise" => Some(SUNRISE),
                        "sunset" => Some(SUNSET),
                        _ => time.split_once(':').and_then(|(h, m)| {
                            let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
                            (h < 24 && m < 60).then(|| (h * 60 + m) / 30 * 30)
                        }),
                    };
                    if let (Some(slot), Some(value)) =
                        (slot, fields.next().and_then(|v| v.parse::<u32>().ok()))
                    {
                        config.point_at(slot).set(id, value.min(100));
                    }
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
                (Some("hotkey"), Some(action), Some(modifiers)) => {
                    let Some(action) = Action::parse(action) else {
                        continue;
                    };
                    let Ok(modifiers) = modifiers.parse() else {
                        continue;
                    };
                    let Some(vk) = fields.next().and_then(|v| v.parse().ok()) else {
                        continue;
                    };
                    config.hotkeys.push(Hotkey {
                        action,
                        modifiers,
                        vk,
                    });
                }
                _ => {}
            }
        }
        config.schedule.sort_by_key(|p| p.time);
        config.presets.sort();
        config
    }

    fn point_at(&mut self, time: u32) -> &mut Point {
        let i = match self.schedule.iter().position(|p| p.time == time) {
            Some(i) => i,
            None => {
                self.schedule.push(Point {
                    time,
                    values: Vec::new(),
                });
                self.schedule.len() - 1
            }
        };
        &mut self.schedule[i]
    }

    pub fn save(&self) {
        let mut text = format!(
            "linked\t{}\nstep\t{}\ninvert_scroll\t{}\nosd_position\t{}\nmaterial\t{}\nschedule_on\t{}\ntransition\t{}\n",
            self.linked as u8,
            self.step,
            self.invert_scroll as u8,
            self.osd_position,
            self.material as u8,
            self.schedule_on as u8,
            self.transition
        );
        text += &format!(
            "idle\t{}\t{}\t{}\n",
            self.idle_on as u8, self.idle_minutes, self.idle_level
        );
        if let Some(city) = self.city {
            text += &format!("city\t{}\n", city.id);
        }
        for p in &self.schedule {
            let time = match p.time {
                SUNRISE => "sunrise".to_owned(),
                SUNSET => "sunset".to_owned(),
                t => format!("{:02}:{:02}", t / 60, t % 60),
            };
            for (id, value) in &p.values {
                text += &format!("schedule\t{time}\t{id}\t{value}\n");
            }
        }
        for d in &self.displays {
            if !d.hidden && d.name.is_empty() && (d.offset, d.min, d.max) == (0, 0, 100) {
                continue;
            }
            text += &format!(
                "display\t{}\t{}\t{}\t{}\t{}\t{}\n",
                d.id, d.hidden as u8, d.name, d.offset, d.min, d.max
            );
        }
        text += &format!("app_monitor_only\t{}\n", self.app_monitor_only as u8);
        for (exe, level) in &self.apps {
            text += &format!("app\t{exe}\t{level}\n");
        }
        for p in &self.presets {
            text += &format!("preset\t{p}\n");
        }
        for h in &self.hotkeys {
            text += &format!("hotkey\t{}\t{}\t{}\n", h.action.name(), h.modifiers, h.vk);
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
