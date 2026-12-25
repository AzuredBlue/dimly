use std::collections::HashSet;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub const VCP_CONTRAST: u8 = 0x12;
pub const VCP_INPUT: u8 = 0x60;
pub const VCP_VOLUME: u8 = 0x62;

/// A monitor's other DDC/CI controls; `None` where it has none.
#[derive(Clone, Default)]
pub struct Controls {
    /// Percent.
    pub contrast: Option<u32>,
    pub volume: Option<u32>,
    /// The MCCS input source codes it lists, and the current one.
    pub inputs: Vec<u32>,
    pub input: Option<u32>,
}

pub trait Brightness: Send {
    /// Current brightness in percent (0-100).
    fn get(&mut self) -> Result<u32>;
    /// Sets brightness in percent (0-100).
    fn set(&mut self, percent: u32) -> Result<()>;
    fn has_controls(&self) -> bool {
        false
    }
    fn controls(&mut self) -> Result<Controls> {
        Err("not supported".into())
    }
    /// Contrast and volume in percent; the input as its MCCS code.
    fn set_control(&mut self, _code: u8, _value: u32) -> Result<()> {
        Err("not supported".into())
    }
}

pub fn percent(current: u32, max: u32) -> u32 {
    (current.min(max) * 100 + max / 2) / max.max(1)
}

pub fn raw(percent: u32, max: u32) -> u32 {
    (percent.min(100) * max + 50) / 100
}

/// The input codes in a capabilities string's `vcp(... 60(0F 11 12) ...)`.
pub fn inputs(capabilities: &str) -> Vec<u32> {
    let Some(start) = capabilities.to_ascii_lowercase().find("vcp(") else {
        return Vec::new();
    };
    let vcp = &capabilities[start + 4..];
    let (mut depth, mut token) = (0, 0);
    for (i, c) in vcp.char_indices() {
        match c {
            '(' if depth == 0 && vcp[token..i].trim() == "60" => {
                let list = vcp[i + 1..].split(')').next().unwrap_or_default();
                // Some monitors leave out the spaces.
                let digits: Vec<u8> = list.bytes().filter(u8::is_ascii_hexdigit).collect();
                return digits
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .filter_map(|d| u32::from_str_radix(std::str::from_utf8(d).ok()?, 16).ok())
                    .collect();
            }
            '(' => depth += 1,
            ')' if depth == 0 => break,
            ')' => {
                depth -= 1;
                token = i + 1;
            }
            ' ' if depth == 0 => token = i + 1,
            _ => {}
        }
    }
    Vec::new()
}

pub struct Display {
    /// Stable across restarts; used as the settings key.
    pub id: String,
    pub name: String,
    /// The GDI name of the monitor it shows, such as \\.\DISPLAY1, or its output's name on Linux, such
    /// as DP-1; empty if unknown.
    pub monitor: String,
    pub backend: Box<dyn Brightness>,
}

/// Settings keys must be non-empty and unique: repeats get "#2", "#3"... in enumeration order.
pub fn unique_ids(displays: &mut [Display]) {
    let mut seen = HashSet::new();
    for d in displays {
        // The settings file is tab-separated, one display per line.
        let mut base = d.id.replace(['\t', '\r', '\n'], " ");
        if base.is_empty() {
            base = "display".into();
        }
        d.id = base.clone();
        let mut n = 1;
        while !seen.insert(d.id.clone()) {
            n += 1;
            d.id = format!("{base}#{n}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dummy;

    impl Brightness for Dummy {
        fn get(&mut self) -> Result<u32> {
            Ok(0)
        }

        fn set(&mut self, _: u32) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn inputs() {
        let caps = "(prot(monitor)type(lcd)cmds(01 02 03)vcp(02 04 14(05 08 0B) 60( 0F 11 12) 62 D6(01 04))mccs_ver(2.1))";
        assert_eq!(super::inputs(caps), [0x0F, 0x11, 0x12]);
        assert_eq!(
            super::inputs("vcp(10 12 14(05 06)60(0f1b) 160(01))"),
            [0x0F, 0x1B]
        );
        assert_eq!(super::inputs("vcp(10 12 160(01 02))"), [] as [u32; 0]);
        assert_eq!(super::inputs("type(lcd)"), [] as [u32; 0]);
    }

    #[test]
    fn unique_ids() {
        let mut displays: Vec<Display> = ["", "", "a", "a#2", "a", "b\tc"]
            .into_iter()
            .map(|id| Display {
                id: id.into(),
                name: String::new(),
                monitor: String::new(),
                backend: Box::new(Dummy),
            })
            .collect();
        super::unique_ids(&mut displays);
        let ids: Vec<&str> = displays.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, ["display", "display#2", "a", "a#2", "a#3", "b c"]);
    }
}
