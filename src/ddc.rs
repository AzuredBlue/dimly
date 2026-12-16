use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{E_FAIL, HANDLE, LPARAM, LUID, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::core::{BOOL, Error, Result};

use crate::display::{Brightness, Display};

const VCP_BRIGHTNESS: u8 = 0x10;

struct Monitor {
    handle: HANDLE,
    max: Option<u32>,
}

// SAFETY: the handle is not thread-affine and is owned by exactly one Monitor.
unsafe impl Send for Monitor {}

impl Monitor {
    /// Returns the raw (current, max) brightness.
    fn read(&mut self) -> Result<(u32, u32)> {
        let (mut current, mut max) = (0, 0);
        let ok = unsafe {
            GetVCPFeatureAndVCPFeatureReply(
                self.handle,
                VCP_BRIGHTNESS,
                None,
                &mut current,
                Some(&mut max),
            )
        };
        if ok == 0 {
            return Err(Error::from_thread());
        }
        if max == 0 {
            return Err(E_FAIL.into());
        }
        self.max = Some(max);
        Ok((current, max))
    }
}

impl Brightness for Monitor {
    fn get(&mut self) -> Result<u32> {
        let (current, max) = self.read()?;
        Ok((current.min(max) * 100 + max / 2) / max)
    }

    fn set(&mut self, percent: u32) -> Result<()> {
        let max = match self.max {
            Some(max) => max,
            None => self.read()?.1,
        };
        let raw = (percent.min(100) * max + 50) / 100;
        if unsafe { SetVCPFeature(self.handle, VCP_BRIGHTNESS, raw) } == 0 {
            return Err(Error::from_thread());
        }
        Ok(())
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        let _ = unsafe { DestroyPhysicalMonitor(self.handle) };
    }
}

/// The displays, and whether every monitor Windows shows got one.
pub fn enumerate() -> (Vec<Display>, bool, usize) {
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
                backend: Box::new(Monitor {
                    handle: monitor.hPhysicalMonitor,
                    max: None,
                }),
            });
        }
    }
    complete &= paths
        .iter()
        .all(|p| p.internal || gdis.contains(&p.gdi_device));
    let internal = paths.iter().filter(|p| p.internal).count();
    (displays, complete, internal)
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

fn gdi_device_name(hmonitor: HMONITOR) -> Option<String> {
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
