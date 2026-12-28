//! The outputs KWin shows, and the monitors connected to them.
use crate::platform::Rect;
use std::path::{Path, PathBuf};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};
use wayland_protocols_plasma::output_order::v1::client::kde_output_order_v1::{
    self, KdeOutputOrderV1,
};

#[derive(Default)]
pub struct Output {
    /// Its connector, such as DP-1.
    pub name: String,
    /// Its place on the desktop, in logical pixels.
    pub area: Rect,
    /// The longer side of its picture, in physical pixels.
    pixels: i32,
    // Only read during discovery. A new enumeration takes a fresh snapshot.
    folder: Option<PathBuf>,
    edid: Option<Vec<u8>>,
}

impl Output {
    /// How many physical pixels a logical one takes.
    pub fn scale(&self) -> f32 {
        let Rect {
            left,
            top,
            right,
            bottom,
        } = self.area;
        let longer = (right - left).max(bottom - top);
        if longer > 0 && self.pixels > 0 {
            self.pixels as f32 / longer as f32
        } else {
            1.
        }
    }

    /// Whether it is a built-in panel.
    pub fn internal(&self) -> bool {
        ["eDP", "LVDS", "DSI"]
            .iter()
            .any(|kind| self.name.starts_with(kind))
    }

    /// The EDID of the monitor connected to it.
    pub fn edid(&self) -> Option<&[u8]> {
        self.edid.as_deref()
    }

    /// The number of the I2C bus to the monitor, if the graphics driver tells.
    pub fn bus(&self) -> Option<i32> {
        let bus = self.folder.as_ref()?.join("ddc").read_link().ok()?;
        bus.file_name()?
            .to_str()?
            .strip_prefix("i2c-")?
            .parse()
            .ok()
    }
}

/// Only discovery needs kernel metadata. Popup placement just uses `outputs`.
pub fn monitor_outputs() -> Vec<Output> {
    let mut list = outputs();
    read_connectors(&mut list, Path::new("/sys/class/drm"));
    list
}

fn read_connectors(list: &mut [Output], drm: &Path) {
    if list.is_empty() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(drm) else {
        return;
    };
    for entry in entries.flatten() {
        // The connector follows the graphics card's name, as in card1-DP-1.
        let file = entry.file_name();
        let Some((_, name)) = file.to_str().and_then(|n| n.split_once('-')) else {
            continue;
        };
        if let Some(output) = list
            .iter_mut()
            .find(|o| o.name == name && o.folder.is_none())
        {
            let folder = entry.path();
            output.edid = std::fs::read(folder.join("edid")).ok();
            output.folder = Some(folder);
        }
    }
}

/// What identifies a monitor in its EDID.
#[derive(Debug, PartialEq)]
pub struct Edid {
    /// The manufacturer's three letters and the product's code, such as DEL40A1.
    pub model: String,
    /// The product's name, or empty.
    pub name: String,
    /// Empty if the monitor has none of its own.
    pub serial: String,
}

impl Edid {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let base = bytes.get(..128)?;
        if base[..8] != [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0] {
            return None;
        }
        let vendor = u16::from_be_bytes([base[8], base[9]]);
        let letters = [10, 5, 0].map(|shift| char::from(b'@' + (vendor >> shift & 0x1f) as u8));
        let product = u16::from_le_bytes([base[10], base[11]]);
        let text = |tag| {
            let found = base[54..126]
                .chunks(18)
                .find(|d| d[..3] == [0, 0, 0] && d[3] == tag)?;
            let text = found[5..].split(|&b| b == b'\n').next()?;
            Some(String::from_utf8_lossy(text).trim().to_owned())
        };
        let number = u32::from_le_bytes([base[12], base[13], base[14], base[15]]);
        // Makers fill in the same number, or text such as 0x00000000, when they do not count.
        let serial = text(0xff).filter(|s| !s.trim_start_matches("0x").chars().all(|c| c == '0'));
        let counted = ![0, 1, 0x0101_0101, u32::MAX].contains(&number);
        Some(Self {
            model: format!("{}{product:04X}", String::from_iter(letters)),
            name: text(0xfc).unwrap_or_default(),
            serial: serial
                .or_else(|| counted.then(|| number.to_string()))
                .unwrap_or_default(),
        })
    }
}

#[derive(Default)]
struct State {
    outputs: Vec<(WlOutput, Output)>,
    /// The connectors' names, the primary output's first.
    order: Vec<String>,
}

/// The outputs in the user's order, the primary one first. Asks KWin each time, from any thread.
pub fn outputs() -> Vec<Output> {
    let read = || {
        let connection = Connection::connect_to_env().ok()?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection).ok()?;
        let handle = queue.handle();
        let mut state = State::default();
        let places: Option<ZxdgOutputManagerV1> = globals.bind(&handle, 1..=3, ()).ok();
        let _order: Option<KdeOutputOrderV1> = globals.bind(&handle, 1..=1, ()).ok();
        for global in globals.contents().clone_list() {
            // From version 4, outputs have a name.
            if global.interface == "wl_output" && global.version >= 4 {
                let output: WlOutput = globals.registry().bind(global.name, 4, &handle, ());
                if let Some(places) = &places {
                    places.get_xdg_output(&output, &handle, output.clone());
                }
                state.outputs.push((output, Output::default()));
            }
        }
        queue.roundtrip(&mut state).ok()?;
        Some(state)
    };
    let State { outputs, order } = read().unwrap_or_default();
    let mut outputs: Vec<Output> = outputs.into_iter().map(|o| o.1).collect();
    outputs.sort_by_key(|o| {
        order
            .iter()
            .position(|n| *n == o.name)
            .unwrap_or(usize::MAX)
    });
    outputs
}

impl State {
    fn output(&mut self, of: &WlOutput) -> Option<&mut Output> {
        Some(&mut self.outputs.iter_mut().find(|o| o.0 == *of)?.1)
    }
}

impl Dispatch<WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(o) = state.output(output) else {
            return;
        };
        match event {
            wl_output::Event::Name { name } => o.name = name,
            wl_output::Event::Mode { width, height, .. } => o.pixels = width.max(height),
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, WlOutput> for State {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        output: &WlOutput,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(Output { area, .. }) = state.output(output) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                area.right += x - area.left;
                area.bottom += y - area.top;
                (area.left, area.top) = (x, y);
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                (area.right, area.bottom) = (area.left + width, area.top + height);
            }
            _ => {}
        }
    }
}

impl Dispatch<KdeOutputOrderV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &KdeOutputOrderV1,
        event: kde_output_order_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let kde_output_order_v1::Event::Output { output_name } = event {
            state.order.push(output_name);
        }
    }
}

ignore_registry!(State);
delegate_noop!(State: ZxdgOutputManagerV1);

#[cfg(test)]
mod tests {
    use super::*;

    fn edid(number: u32, serial: &str) -> Vec<u8> {
        let mut bytes = vec![0u8; 128];
        bytes[1..7].fill(0xff);
        bytes[8..12].copy_from_slice(&[0x10, 0xac, 0xa1, 0x40]);
        bytes[12..16].copy_from_slice(&number.to_le_bytes());
        for (at, tag, text) in [(54, 0xfc, "DELL U2720Q\n "), (72, 0xff, serial)] {
            bytes[at + 3] = tag;
            bytes[at + 5..][..text.len()].copy_from_slice(text.as_bytes());
        }
        bytes
    }

    #[test]
    fn connector_snapshot_pairs_edid_and_bus_and_refreshes_after_hotplug() {
        let drm = std::env::temp_dir().join(format!("dimly-drm-{}", std::process::id()));
        std::fs::create_dir(&drm).unwrap();
        let dir = drm.join("card1-DP-1");
        std::fs::create_dir(&dir).unwrap();
        std::os::unix::fs::symlink("../i2c-7", dir.join("ddc")).unwrap();
        let snapshot = || {
            let mut list = [
                Output {
                    name: "DP-1".into(),
                    ..Default::default()
                },
                Output {
                    name: "DP-10".into(),
                    ..Default::default()
                },
            ];
            read_connectors(&mut list, &drm);
            list
        };
        std::fs::write(dir.join("edid"), [1]).unwrap();
        let [first, other] = snapshot();
        assert_eq!(first.bus(), Some(7));
        assert_eq!(other.bus(), None);
        std::fs::write(dir.join("edid"), [2]).unwrap();
        assert_eq!(first.edid(), Some([1].as_slice()));
        assert_eq!(snapshot()[0].edid(), Some([2].as_slice()));
        std::fs::remove_dir_all(drm).unwrap();
    }

    #[test]
    fn edid_fields() {
        let parsed = Edid::parse(&edid(7, "8LXN\n")).unwrap();
        assert_eq!(
            (&*parsed.model, &*parsed.name, &*parsed.serial),
            ("DEL40A1", "DELL U2720Q", "8LXN")
        );
        let serial = |number, text| Edid::parse(&edid(number, text)).unwrap().serial;
        assert_eq!(serial(77, "0x00000000\n"), "77");
        assert_eq!(serial(0x0101_0101, "\n"), "");
        assert_eq!(Edid::parse(&[0; 128]), None);
        assert_eq!(Edid::parse(&[]), None);
    }
}
