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
    pub displays: Vec<DisplayPrefs>,
}

#[derive(Default)]
pub struct DisplayPrefs {
    pub id: String,
    /// Empty means the detected name is used.
    pub name: String,
    pub hidden: bool,
}

impl Config {
    pub fn load() -> Self {
        let mut config = Self::default();
        let Ok(text) = std::fs::read_to_string(path()) else {
            return config;
        };
        for line in text.lines() {
            let mut fields = line.split('\t');
            match (fields.next(), fields.next(), fields.next()) {
                (Some("linked"), Some(value), _) => config.linked = value == "1",
                (Some("display"), Some(id), Some(hidden)) => config.displays.push(DisplayPrefs {
                    id: id.into(),
                    hidden: hidden == "1",
                    name: fields.next().unwrap_or_default().into(),
                }),
                _ => {}
            }
        }
        config
    }

    pub fn save(&self) {
        let mut text = format!("linked\t{}\n", self.linked as u8);
        for d in self
            .displays
            .iter()
            .filter(|d| d.hidden || !d.name.is_empty())
        {
            text += &format!("display\t{}\t{}\t{}\n", d.id, d.hidden as u8, d.name);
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

    pub fn display(&self, id: &str) -> Option<&DisplayPrefs> {
        self.displays.iter().find(|d| d.id == id)
    }

    pub fn display_mut(&mut self, id: &str) -> &mut DisplayPrefs {
        match self.displays.iter().position(|d| d.id == id) {
            Some(i) => &mut self.displays[i],
            None => {
                self.displays.push(DisplayPrefs {
                    id: id.into(),
                    ..Default::default()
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
