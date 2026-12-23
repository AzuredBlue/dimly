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
