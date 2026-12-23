use std::cell::OnceCell;
use std::mem::ManuallyDrop;

use windows::Win32::Foundation::E_UNEXPECTED;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    CoSetProxyBlanket, CoUninitialize, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_IMP_LEVEL_IMPERSONATE, SAFEARRAY,
};
use windows::Win32::System::Ole::{SafeArrayAccessData, SafeArrayUnaccessData};
use windows::Win32::System::Variant::{
    VARENUM, VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_I4, VT_UI1, VT_UI2, VariantClear,
};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WBEM_E_INVALID_CLASS, WBEM_E_NOT_SUPPORTED,
    WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_FLAG_RETURN_WBEM_COMPLETE,
    WBEM_INFINITE, WbemLocator,
};
use windows::core::{BSTR, Error, PCWSTR, Result, w};

use crate::display::{self, Brightness, Display};

struct Panel {
    brightness_path: String,
    methods_path: String,
}

impl Brightness for Panel {
    fn get(&mut self) -> display::Result<u32> {
        let instance = object(&services()?, &BSTR::from(&self.brightness_path))?;
        Ok(property(&instance, w!("CurrentBrightness"), integer)?)
    }

    fn set(&mut self, percent: u32) -> display::Result<()> {
        let services = services()?;
        let class = object(&services, &BSTR::from("WmiMonitorBrightnessMethods"))?;
        let mut signature = None;
        unsafe {
            class.GetMethod(
                w!("WmiSetBrightness"),
                0,
                &mut signature,
                std::ptr::null_mut(),
            )?;
            let arguments = signature
                .ok_or(Error::from(E_UNEXPECTED))?
                .SpawnInstance(0)?;
            put(&arguments, w!("Timeout"), VT_I4, 0)?;
            put(&arguments, w!("Brightness"), VT_UI1, percent.min(100) as u8)?;
            services.ExecMethod(
                &BSTR::from(&self.methods_path),
                &BSTR::from("WmiSetBrightness"),
                WBEM_FLAG_RETURN_WBEM_COMPLETE,
                None,
                &arguments,
                None,
                None,
            )?;
        }
        Ok(())
    }
}

/// The panels, and whether WMI could be asked: it may not be running yet right after sign-in.
pub fn enumerate() -> (Vec<Display>, bool) {
    // A scratch thread, so the caller's COM apartment is left untouched.
    let panels = std::thread::scope(|scope| {
        scope
            .spawn(|| unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
                let panels = panels();
                CoUninitialize();
                panels
            })
            .join()
            .unwrap_or_else(|_| Err(E_UNEXPECTED.into()))
    });
    let complete = panels.is_ok();
    let displays = panels
        .unwrap_or_default()
        .into_iter()
        .map(|(id, name, panel)| Display {
            id,
            name,
            monitor: String::new(),
            backend: Box::new(panel),
        })
        .collect();
    (displays, complete)
}

fn panels() -> Result<Vec<(String, String, Panel)>> {
    let services = connect()?;
    let brightness = match instances(&services, "WmiMonitorBrightness") {
        // What desktops without a built-in panel report.
        Err(e) if [WBEM_E_NOT_SUPPORTED.0, WBEM_E_INVALID_CLASS.0].contains(&e.code().0) => {
            return Ok(Vec::new());
        }
        result => result?,
    };
    if brightness.is_empty() {
        return Ok(Vec::new());
    }
    let methods = instances(&services, "WmiMonitorBrightnessMethods")?;
    let ids = instances(&services, "WmiMonitorID").unwrap_or_default();

    let mut panels = Vec::new();
    for instance in &brightness {
        if !property(instance, w!("Active"), boolean).unwrap_or(false) {
            continue;
        }
        let Ok(key) = property(instance, w!("InstanceName"), string) else {
            continue;
        };
        let matches = |other: &&IWbemClassObject| {
            property(other, w!("InstanceName"), string).is_ok_and(|name| name == key)
        };
        let Some(method) = methods.iter().find(matches) else {
            continue;
        };
        let name = ids
            .iter()
            .find(matches)
            .and_then(|id| property(id, w!("UserFriendlyName"), char_codes).ok())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Built-in display".into());
        if let (Ok(brightness_path), Ok(methods_path)) = (
            property(instance, w!("__PATH"), string),
            property(method, w!("__PATH"), string),
        ) {
            panels.push((
                key.clone(),
                name,
                Panel {
                    brightness_path,
                    methods_path,
                },
            ));
        }
    }
    Ok(panels)
}

/// The calling thread's connection, opened on first use.
fn services() -> Result<IWbemServices> {
    // ManuallyDrop: no COM release from a thread-local destructor at thread exit.
    thread_local!(static SERVICES: OnceCell<ManuallyDrop<IWbemServices>> = const { OnceCell::new() });
    SERVICES.with(|cell| {
        if let Some(services) = cell.get() {
            return Ok(IWbemServices::clone(services));
        }
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        let services = connect()?;
        let _ = cell.set(ManuallyDrop::new(services.clone()));
        Ok(services)
    })
}

fn connect() -> Result<IWbemServices> {
    unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let empty = BSTR::new();
        let services = locator.ConnectServer(
            &BSTR::from(r"root\WMI"),
            &empty,
            &empty,
            &empty,
            0,
            &empty,
            None,
        )?;
        CoSetProxyBlanket(
            &services,
            10, // RPC_C_AUTHN_WINNT
            0,  // RPC_C_AUTHZ_NONE
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )?;
        Ok(services)
    }
}

fn instances(services: &IWbemServices, class: &str) -> Result<Vec<IWbemClassObject>> {
    unsafe {
        let rows = services.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from(format!("SELECT * FROM {class}")),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )?;
        let mut instances = Vec::new();
        loop {
            let mut row = [None];
            let mut returned = 0;
            rows.Next(WBEM_INFINITE, &mut row, &mut returned).ok()?;
            match row {
                [Some(instance)] => instances.push(instance),
                _ => return Ok(instances),
            }
        }
    }
}

fn object(services: &IWbemServices, path: &BSTR) -> Result<IWbemClassObject> {
    let mut object = None;
    unsafe {
        services.GetObject(
            path,
            WBEM_FLAG_RETURN_WBEM_COMPLETE,
            None,
            Some(&mut object),
            None,
        )?;
    }
    object.ok_or_else(|| E_UNEXPECTED.into())
}

fn property<T>(
    object: &IWbemClassObject,
    name: PCWSTR,
    read: fn(&VARIANT) -> Result<T>,
) -> Result<T> {
    let mut value = VARIANT::default();
    unsafe {
        object.Get(name, 0, &mut value, None, None)?;
        let result = read(&value);
        VariantClear(&mut value)?;
        result
    }
}

// WMI returns uint8 as VT_UI1, but uint16 and uint32 as VT_I4.
fn integer(value: &VARIANT) -> Result<u32> {
    unsafe {
        let value = &value.Anonymous.Anonymous;
        match value.vt {
            VT_UI1 => Ok(value.Anonymous.bVal.into()),
            VT_I4 => Ok(value.Anonymous.lVal as u32),
            _ => Err(Error::from(E_UNEXPECTED)),
        }
    }
}

fn boolean(value: &VARIANT) -> Result<bool> {
    unsafe {
        let value = &value.Anonymous.Anonymous;
        match value.vt {
            VT_BOOL => Ok(value.Anonymous.boolVal.0 != 0),
            _ => Err(E_UNEXPECTED.into()),
        }
    }
}

fn string(value: &VARIANT) -> Result<String> {
    unsafe {
        let value = &value.Anonymous.Anonymous;
        match value.vt {
            VT_BSTR => Ok(String::from_utf16_lossy(&value.Anonymous.bstrVal)),
            _ => Err(E_UNEXPECTED.into()),
        }
    }
}

/// A zero-padded array of UTF-16 code units.
fn char_codes(value: &VARIANT) -> Result<String> {
    unsafe {
        let value = &value.Anonymous.Anonymous;
        let array = value.Anonymous.parray;
        let codes: Vec<u16> = if value.vt.0 == VT_ARRAY.0 | VT_I4.0 {
            elements::<i32>(array)?
                .iter()
                .map(|&code| code as u16)
                .collect()
        } else if value.vt.0 == VT_ARRAY.0 | VT_UI2.0 {
            elements::<u16>(array)?
        } else {
            return Err(E_UNEXPECTED.into());
        };
        let length = codes
            .iter()
            .position(|&code| code == 0)
            .unwrap_or(codes.len());
        Ok(String::from_utf16_lossy(&codes[..length]))
    }
}

/// Copies a one-dimensional SAFEARRAY whose element type is `T`.
unsafe fn elements<T: Copy>(array: *const SAFEARRAY) -> Result<Vec<T>> {
    unsafe {
        let mut data = std::ptr::null_mut();
        SafeArrayAccessData(array, &mut data)?;
        let length = (*array).rgsabound[0].cElements as usize;
        let elements = if length == 0 || data.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(data.cast::<T>(), length).to_vec()
        };
        SafeArrayUnaccessData(array)?;
        Ok(elements)
    }
}

fn put(object: &IWbemClassObject, name: PCWSTR, vt: VARENUM, number: u8) -> Result<()> {
    let mut value = VARIANT::default();
    unsafe {
        let inner = &mut *value.Anonymous.Anonymous;
        inner.vt = vt;
        if vt == VT_I4 {
            inner.Anonymous.lVal = number.into();
        } else {
            inner.Anonymous.bVal = number;
        }
        object.Put(name, 0, &value, 0)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    #[ignore = "changes the brightness of real hardware"]
    fn wmi_round_trip() {
        let start = Instant::now();
        let (displays, _) = enumerate();
        println!(
            "enumerate() took {:?}, {} display(s)",
            start.elapsed(),
            displays.len()
        );

        for mut display in displays {
            let backend = &mut display.backend;
            let original = backend.get().unwrap();
            let target = if original > 50 {
                original - 20
            } else {
                original + 20
            };
            backend.set(target).unwrap();
            let read = backend.get();
            backend.set(original).unwrap();
            println!("{}: {original} -> {target}, read {read:?}", display.name);
        }
    }
}
