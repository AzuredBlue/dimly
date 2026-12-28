//! Brightness goes through Plasma's power manager, for external monitors too, so that Plasma's own
//! slider and Dimly's agree.
use super::outputs::{Edid, Output, outputs};
use super::{bus, ddc};
use crate::display::{Brightness, Controls, Display, Result, percent, raw};
use crate::with_app;
use std::cmp::Reverse;

const SERVICE: &str = "org.kde.ScreenBrightness";
const PATH: &str = "/org/kde/ScreenBrightness";
const DISPLAY: &str = "org.kde.ScreenBrightness.Display";
/// A flag of SetBrightness: Plasma does not show its own overlay.
const SUPPRESS_INDICATOR: u32 = 1;

struct Screen {
    path: String,
    /// The raw maximum.
    max: i32,
    /// An external monitor's other controls.
    ddc: Option<ddc::Monitor>,
}

impl Screen {
    // Fetch the description in one round trip. Brightness itself is read later
    // by the worker, after discovery and in order with writes.
    fn description(&self) -> Option<(i32, String, bool)> {
        let properties = (
            SERVICE,
            self.path.as_str(),
            "org.freedesktop.DBus.Properties",
        );
        let reply = bus::call(properties, "GetAll", &DISPLAY).ok()?;
        let mut values: std::collections::HashMap<String, zbus::zvariant::OwnedValue> =
            bus::read(&reply).ok()?;
        Some((
            values.remove("MaxBrightness")?.try_into().ok()?,
            values.remove("Label")?.try_into().ok()?,
            values.remove("IsInternal")?.try_into().ok()?,
        ))
    }

    fn property<T: TryFrom<zbus::zvariant::OwnedValue>>(&self, name: &str) -> zbus::Result<T>
    where
        T::Error: Into<zbus::zvariant::Error>,
    {
        bus::get((SERVICE, &self.path, DISPLAY), name)
    }
}

impl Brightness for Screen {
    fn get(&mut self) -> Result<u32> {
        let raw: i32 = self.property("Brightness")?;
        Ok(percent(raw.max(0) as u32, self.max as u32))
    }

    fn set(&mut self, percent: u32) -> Result<()> {
        let raw = raw(percent, self.max as u32) as i32;
        let to = (SERVICE, &*self.path, DISPLAY);
        bus::call(to, "SetBrightness", &(raw, SUPPRESS_INDICATOR))?;
        Ok(())
    }

    fn signal_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or_default()
    }

    fn has_controls(&self) -> bool {
        self.ddc.as_ref().is_some_and(ddc::Monitor::answers)
    }

    fn controls(&mut self) -> Result<Controls> {
        self.ddc.as_mut().ok_or("not supported")?.controls()
    }

    fn set_control(&mut self, code: u8, value: u32) -> Result<()> {
        let ddc = self.ddc.as_ref().ok_or("not supported")?;
        ddc.set_control(code, value)
    }
}

/// Follows displays that come and go, and changes made elsewhere, as with the keyboard's brightness
/// keys.
pub fn watch() {
    for member in ["DisplayAdded", "DisplayRemoved"] {
        bus::listen(bus::signal((SERVICE, PATH, SERVICE), member), |_| {
            #[cfg(feature = "trace")]
            crate::trace::event("display change");
            crate::display_changed();
        });
    }
    // Once restarted, it may have other displays under the same names, without signals for them.
    bus::listen(bus::owner_changed(SERVICE), |message| {
        let body = message.body();
        let change = body.deserialize::<(&str, &str, &str)>();
        if change.is_ok_and(|(_, _, owner)| !owner.is_empty()) {
            #[cfg(feature = "trace")]
            crate::trace::event("power manager started");
            crate::display_changed();
        }
    });
    let Ok(session) = bus::session() else { return };
    let own = session.unique_name().map(|name| name.to_string());
    let rule = bus::signal((SERVICE, PATH, SERVICE), "BrightnessChanged");
    bus::listen(rule, move |message| {
        let body = message.body();
        let change = body.deserialize::<(&str, i32, &str, &str)>();
        if let Ok((name, _, source, _)) = change
            && Some(source) != own.as_deref()
        {
            with_app(|a| {
                // Keep reads ordered with pending writes. An unknown name or ending a
                // multi-display hold still calls for a full refresh.
                if a.app_hold.is_none()
                    && !name.is_empty()
                    && let Some(e) = a.entries.iter().find(|e| e.signal_name == name)
                {
                    e.worker.refresh();
                } else {
                    a.end_app_hold();
                    a.entries.iter().for_each(|e| e.worker.refresh());
                }
            });
        }
    });
}

/// The displays, and whether they are all there: false while the power manager is not running, as
/// right after login.
pub fn enumerate() -> (Vec<Display>, bool) {
    let names = bus::get::<Vec<String>>((SERVICE, PATH, SERVICE), "DisplaysDBusNames");
    let Ok(names) = names else {
        return (Vec::new(), false);
    };
    let mut complete = !names.is_empty();
    let mut screens = Vec::new();
    for name in names {
        let mut screen = Screen {
            path: format!("{PATH}/{name}"),
            max: 0,
            ddc: None,
        };
        let mut read = || {
            if let Some((max, label, internal)) = screen.description() {
                screen.max = max;
                return Ok((label, internal));
            }
            // Some services only answer individual property requests.
            screen.max = screen.property("MaxBrightness")?;
            zbus::Result::Ok((
                screen.property::<String>("Label")?,
                screen.property::<bool>("IsInternal")?,
            ))
        };
        match read() {
            Ok(described) if screen.max > 0 => screens.push((screen, described)),
            _ => complete = false,
        }
    }
    if screens.is_empty() {
        return (Vec::new(), false);
    }
    let outputs = outputs();
    let monitors: Vec<Monitor> = outputs.iter().map(Monitor::new).collect();
    let labels: Vec<(String, bool)> = screens.iter().map(|s| s.1.clone()).collect();
    let found = assign(&labels, &monitors);
    let displays = screens
        .into_iter()
        .zip(found)
        .map(|((mut screen, (label, _)), monitor)| {
            let connector = monitor.map(|m| m.connector.clone()).unwrap_or_default();
            let output = outputs.iter().find(|o| o.name == connector);
            screen.ddc = output.and_then(|o| ddc::Monitor::new(o, &outputs));
            Display {
                id: monitor.map_or_else(|| label.clone(), |m| m.id(&monitors)),
                name: label,
                monitor: connector,
                backend: Box::new(screen),
            }
        })
        .collect();
    (displays, complete)
}

/// The monitor connected to an output.
struct Monitor {
    connector: String,
    internal: bool,
    /// The product's name, or empty.
    name: String,
    /// Its EDID's model and serial number, either of which can be empty.
    model: String,
    serial: String,
}

impl Monitor {
    fn new(output: &Output) -> Self {
        let edid = output.edid().and_then(Edid::parse);
        let (model, name, serial) =
            edid.map_or_else(Default::default, |e| (e.model, e.name, e.serial));
        Self {
            connector: output.name.clone(),
            internal: output.internal(),
            name,
            model,
            serial,
        }
    }

    /// Follows the monitor to another connector if its serial number tells it apart.
    fn id(&self, all: &[Self]) -> String {
        let same = |m: &&Self| m.model == self.model && m.serial == self.serial;
        if self.model.is_empty() {
            self.connector.clone()
        } else if self.serial.is_empty() || all.iter().filter(same).count() > 1 {
            format!("{}@{}", self.model, self.connector)
        } else {
            format!("{}#{}", self.model, self.serial)
        }
    }
}

/// The monitor of each display, which the power manager only gives a label, with the product's name
/// for external monitors, and whether it is built in. Both lists are in the user's order, which
/// tells identical monitors apart.
fn assign<'a>(displays: &[(String, bool)], monitors: &'a [Monitor]) -> Vec<Option<&'a Monitor>> {
    let mut free: Vec<&Monitor> = monitors.iter().collect();
    let mut found: Vec<Option<&Monitor>> = displays
        .iter()
        .map(|(label, internal)| {
            let fits = |m: &Monitor| {
                m.internal == *internal
                    && (*internal || !m.name.is_empty() && label.contains(&m.name))
            };
            // The first with the longest name, as P2419H is also in P2419HC.
            let fitting = (0..free.len()).filter(|&i| fits(free[i]));
            let i = fitting.min_by_key(|&i| Reverse(free[i].name.len()))?;
            Some(free.remove(i))
        })
        .collect();
    // Monitors without a name, if there is no doubt about which ones are left.
    let left = displays.iter().zip(&mut found).filter(|(_, m)| m.is_none());
    let left: Vec<_> = left.map(|(_, m)| m).collect();
    if left.len() == free.len() {
        for (display, monitor) in left.into_iter().zip(free) {
            *display = Some(monitor);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(connector: &str, name: &str, serial: &str) -> Monitor {
        Monitor {
            connector: connector.into(),
            internal: connector.starts_with("eDP"),
            name: name.into(),
            model: format!("ABC{}", name.len()),
            serial: serial.into(),
        }
    }

    fn ids(displays: &[(&str, bool)], monitors: &[Monitor]) -> Vec<String> {
        let displays: Vec<_> = displays.iter().map(|d| (d.0.to_owned(), d.1)).collect();
        assign(&displays, monitors)
            .into_iter()
            .map(|m| m.map_or_else(String::new, |m| m.id(monitors)))
            .collect()
    }

    #[test]
    fn identical_monitors() {
        let monitors = [
            monitor("DP-2", "U2720Q", ""),
            monitor("eDP-1", "", "5"),
            monitor("DP-1", "U2720Q", ""),
        ];
        let displays = [
            ("Dell U2720Q", false),
            ("Built-in Screen", true),
            ("Dell U2720Q", false),
        ];
        assert_eq!(
            ids(&displays, &monitors),
            ["ABC6@DP-2", "ABC0#5", "ABC6@DP-1"]
        );
        // The same serial number on both tells nothing either.
        let monitors = [monitor("DP-2", "A", "1"), monitor("DP-1", "A", "1")];
        let displays = [("X A", false), ("X A", false)];
        assert_eq!(ids(&displays, &monitors), ["ABC1@DP-2", "ABC1@DP-1"]);
    }

    #[test]
    fn names_within_names() {
        let monitors = [
            monitor("DP-1", "DELL P2419H", "1"),
            monitor("DP-2", "DELL P2419HC", "2"),
        ];
        // The first one's brightness cannot be changed.
        assert_eq!(ids(&[("DELL P2419HC", false)], &monitors), ["ABC12#2"]);
    }

    #[test]
    fn monitors_without_brightness() {
        // Plasma does not list a monitor whose brightness it cannot change.
        let monitors = [monitor("DP-1", "A", "1"), monitor("DP-2", "BB", "2")];
        assert_eq!(ids(&[("X BB", false)], &monitors), ["ABC2#2"]);
        assert_eq!(ids(&[("DP-3", false)], &monitors), [""]);
        assert_eq!(ids(&[("DP-1", false)], &monitors[..1]), ["ABC1#1"]);
    }
}
