use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{E_FAIL, HANDLE, LPARAM, LUID, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::core::{BOOL, Error, Result};

use crate::display::{self, Brightness, Controls, Display, VCP_CONTRAST, VCP_INPUT, VCP_VOLUME};

const VCP_BRIGHTNESS: u8 = 0x10;

struct Monitor {
    handle: HANDLE,
    max: Option<u32>,
    /// Read once: a capabilities request takes seconds.
    inputs: Option<Vec<u32>>,
    /// The raw maximum of contrast and of volume.
    control_max: [u32; 2],
}

// SAFETY: the handle is not thread-affine and is owned by exactly one Monitor.
unsafe impl Send for Monitor {}

impl Monitor {
    /// Returns the raw (current, max) brightness.
    fn read(&mut self) -> Result<(u32, u32)> {
        let (current, max) = self.read_vcp(VCP_BRIGHTNESS)?;
        if max == 0 {
            return Err(E_FAIL.into());
        }
        self.max = Some(max);
        Ok((current, max))
    }

    fn read_vcp(&self, code: u8) -> Result<(u32, u32)> {
        let (mut current, mut max) = (0, 0);
        let ok = unsafe {
            GetVCPFeatureAndVCPFeatureReply(self.handle, code, None, &mut current, Some(&mut max))
        };
        if ok == 0 {
            return Err(Error::from_thread());
        }
        Ok((current, max))
    }

    fn write(&self, code: u8, raw: u32) -> Result<()> {
        if unsafe { SetVCPFeature(self.handle, code, raw) } == 0 {
            return Err(Error::from_thread());
        }
        Ok(())
    }

    /// A few tries, as monitors drop DDC/CI replies now and then.
    fn read_again(&self, code: u8) -> Option<(u32, u32)> {
        (0..3).find_map(|_| self.read_vcp(code).ok())
    }
}

fn percent(current: u32, max: u32) -> u32 {
    (current.min(max) * 100 + max / 2) / max.max(1)
}

fn raw(percent: u32, max: u32) -> u32 {
    (percent.min(100) * max + 50) / 100
}

impl Brightness for Monitor {
    fn get(&mut self) -> display::Result<u32> {
        let (current, max) = self.read()?;
        Ok(percent(current, max))
    }

    fn set(&mut self, percent: u32) -> display::Result<()> {
        let max = match self.max {
            Some(max) => max,
            None => self.read()?.1,
        };
        Ok(self.write(VCP_BRIGHTNESS, raw(percent, max))?)
    }

    fn has_controls(&self) -> bool {
        true
    }

    fn controls(&mut self) -> display::Result<Controls> {
        let handle = self.handle;
        let inputs = self
            .inputs
            .get_or_insert_with(|| capabilities(handle).map_or_else(Vec::new, |c| inputs(&c)));
        let inputs = inputs.clone();
        let mut level = |code, slot: usize| {
            let (current, max) = self.read_again(code).filter(|r| r.1 > 0)?;
            self.control_max[slot] = max;
            Some(percent(current, max))
        };
        Ok(Controls {
            contrast: level(VCP_CONTRAST, 0),
            volume: level(VCP_VOLUME, 1),
            input: self.read_again(VCP_INPUT).map(|r| r.0 & 0xff),
            inputs,
        })
    }

    fn set_control(&mut self, code: u8, value: u32) -> display::Result<()> {
        let raw = match code {
            VCP_CONTRAST => raw(value, self.control_max[0]),
            VCP_VOLUME => raw(value, self.control_max[1]),
            _ => value,
        };
        Ok(self.write(code, raw)?)
    }
}

fn capabilities(handle: HANDLE) -> Option<String> {
    let mut len = 0;
    if unsafe { GetCapabilitiesStringLength(handle, &mut len) } == 0 || len == 0 {
        return None;
    }
    let mut text = vec![0u8; len as usize];
    if unsafe { CapabilitiesRequestAndCapabilitiesReply(handle, &mut text) } == 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&text).into_owned())
}

/// The input codes in a capabilities string's `vcp(... 60(0F 11 12) ...)`.
fn inputs(capabilities: &str) -> Vec<u32> {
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
                    .chunks_exact(2)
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

impl Drop for Monitor {
    fn drop(&mut self) {
        let _ = unsafe { DestroyPhysicalMonitor(self.handle) };
    }
}

/// The displays, whether every monitor Windows shows got one, and the GDI names of the built-in
/// panels.
pub fn enumerate() -> (Vec<Display>, bool, Vec<String>) {
    let mut hmonitors: Vec<HMONITOR> = Vec::new();
    let enumerated = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&raw mut hmonitors as isize),
        )
    };

    let paths = active_paths();
    let (paths, paths_complete) = paths.unwrap_or_default();
    let mut complete = enumerated.as_bool() && paths_complete;
    let mut displays = Vec::new();
    let mut gdis = Vec::new();
    for hmonitor in hmonitors {
        let gdi = gdi_device_name(hmonitor).unwrap_or_default();
        gdis.push(gdi.clone());
        let matching: Vec<&Path> = paths.iter().filter(|p| p.gdi_device == gdi).collect();
        // Internal panels are controlled through WMI; in clone mode they share an HMONITOR.
        if !matching.is_empty() && matching.iter().all(|p| p.internal) {
            continue;
        }
        let physical = physical_monitors(hmonitor);
        let external = matching.iter().filter(|p| !p.internal).count();
        complete &= physical.len() >= external.max(1);
        // In clone mode the EDID names can't be matched to physical monitors.
        let path = match (&matching[..], physical.len()) {
            ([p], 1) => Some(*p),
            _ => None,
        };
        let base = matching
            .iter()
            .filter_map(|p| p.id.as_deref())
            .min()
            .unwrap_or(&gdi);
        for (i, monitor) in physical.into_iter().enumerate() {
            let description = monitor.szPhysicalMonitorDescription;
            let description = utf16(&description);
            displays.push(Display {
                id: path
                    .and_then(|p| p.id.clone())
                    .unwrap_or_else(|| format!("{base}#{i}")),
                name: path
                    .map(|p| p.name.clone())
                    .filter(|n| !n.is_empty())
                    .unwrap_or(description),
                monitor: gdi.clone(),
                backend: Box::new(Monitor {
                    handle: monitor.hPhysicalMonitor,
                    max: None,
                    inputs: None,
                    control_max: [100; 2],
                }),
            });
        }
    }
    complete &= paths
        .iter()
        .all(|p| p.internal || gdis.contains(&p.gdi_device));
    let internal = paths.iter().filter(|p| p.internal);
    (
        displays,
        complete,
        internal.map(|p| p.gdi_device.clone()).collect(),
    )
}

unsafe extern "system" fn collect(hmonitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    unsafe { (*(data.0 as *mut Vec<HMONITOR>)).push(hmonitor) };
    true.into()
}

fn physical_monitors(hmonitor: HMONITOR) -> Vec<PHYSICAL_MONITOR> {
    let mut count = 0;
    if unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(hmonitor, &mut count) }.is_err() {
        return Vec::new();
    }
    let mut physical = vec![PHYSICAL_MONITOR::default(); count as usize];
    if unsafe { GetPhysicalMonitorsFromHMONITOR(hmonitor, &mut physical) }.is_err() {
        return Vec::new();
    }
    physical
}

pub fn gdi_device_name(hmonitor: HMONITOR) -> Option<String> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    unsafe { GetMonitorInfoW(hmonitor, (&raw mut info).cast()) }
        .as_bool()
        .then(|| utf16(&info.szDevice))
}

struct Path {
    gdi_device: String,
    /// Survives reboots: the monitor's device path, or its EDID ids and connector.
    id: Option<String>,
    name: String,
    internal: bool,
}

fn active_paths() -> Option<(Vec<Path>, bool)> {
    let (mut path_count, mut mode_count) = (0, 0);
    let sizes = unsafe {
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
    };
    if sizes.is_err() {
        return None;
    }
    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
    let query = unsafe {
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            None,
        )
    };
    if query.is_err() {
        return None;
    }
    paths.truncate(path_count as usize);

    let mut complete = true;
    let paths = paths
        .iter()
        .filter_map(|path| {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: header::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(
                    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    path.sourceInfo.adapterId,
                    path.sourceInfo.id,
                ),
                ..Default::default()
            };
            let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                header: header::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(
                    DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                    path.targetInfo.adapterId,
                    path.targetInfo.id,
                ),
                ..Default::default()
            };
            let failed = unsafe {
                DisplayConfigGetDeviceInfo((&raw mut source).cast()) != 0
                    || DisplayConfigGetDeviceInfo((&raw mut target).cast()) != 0
            };
            complete &= !failed;
            let internal = matches!(
                path.targetInfo.outputTechnology,
                DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
                    | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
                    | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
            );
            let device_path = utf16(&target.monitorDevicePath);
            let edid_valid = unsafe { target.flags.Anonymous.value } & 4 != 0;
            let id = (!device_path.is_empty())
                .then_some(device_path)
                .or_else(|| {
                    edid_valid.then(|| {
                        format!(
                            "edid#{:04x}{:04x}#{}",
                            target.edidManufactureId,
                            target.edidProductCodeId,
                            target.connectorInstance
                        )
                    })
                });
            (!failed).then(|| Path {
                gdi_device: utf16(&source.viewGdiDeviceName),
                id,
                name: utf16(&target.monitorFriendlyDeviceName),
                internal,
            })
        })
        .collect();
    Some((paths, complete))
}

fn header<T>(
    r#type: DISPLAYCONFIG_DEVICE_INFO_TYPE,
    adapter: LUID,
    id: u32,
) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type,
        size: size_of::<T>() as u32,
        adapterId: adapter,
        id,
    }
}

fn utf16(buffer: &[u16]) -> String {
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..len])
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    fn timed<T>(label: &str, f: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let result = f();
        println!("  {label}: {:.1?}", start.elapsed());
        result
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
    #[ignore = "changes the brightness of real monitors"]
    fn round_trip() {
        let (displays, ..) = timed("enumerate", super::enumerate);
        assert!(!displays.is_empty());
        for mut display in displays {
            println!("{}", display.name);
            let backend = &mut display.backend;
            let original = timed("get", || backend.get()).unwrap();
            let target = if original > 50 {
                original - 10
            } else {
                original + 10
            };
            let set = timed("set", || backend.set(target));
            let read_back = timed("get", || backend.get());
            let restore = timed("set", || backend.set(original));
            let restored = timed("get", || backend.get());
            println!(
                "  original {original}%, set {target}%, read {read_back:?}, restored {restored:?}"
            );
            set.unwrap();
            restore.unwrap();
            assert_eq!(read_back.unwrap(), target);
            assert_eq!(restored.unwrap(), original);
        }
    }
}
