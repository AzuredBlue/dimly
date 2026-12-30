//! Contrast, volume and input go over DDC/CI through libddcutil, which Plasma's power manager uses
//! for brightness: it locks a monitor's bus, also against other processes. Without the library, or
//! access to the bus, there are no such controls.
use super::outputs::Output;
use crate::defer;
use crate::display::{Controls, Result, VCP_CONTRAST, VCP_INPUT, VCP_VOLUME, inputs, percent, raw};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::ManuallyDrop;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Where a monitor is connected, and which one it is.
#[derive(Clone, PartialEq)]
struct Place {
    connector: String,
    /// The number of its I2C bus, if known.
    bus: Option<i32>,
    /// The first block of its EDID.
    edid: Vec<u8>,
    /// Whether no other monitor has the same one, as identical ones without serial numbers do.
    unique: bool,
}

pub struct Monitor {
    place: Place,
    /// Read once: a capabilities request takes seconds.
    inputs: Option<Vec<u32>>,
    /// The raw maximum of contrast and of volume.
    control_max: [u32; 2],
}

/// Which monitors answer over DDC/CI. Finding out takes seconds, on a thread of its own.
struct Search {
    answering: Vec<Place>,
    silent: Vec<(Place, Instant)>,
    wanted: Vec<Place>,
    running: bool,
}

static SEARCH: Mutex<Search> = Mutex::new(Search {
    answering: Vec::new(),
    silent: Vec::new(),
    wanted: Vec::new(),
    running: false,
});

/// For how long a monitor that did not answer is not asked again.
const SILENT_FOR: Duration = Duration::from_secs(10);

/// Locked for every use: detecting monitors again ends all others, and reading several monitors'
/// buses at once can hang amdgpu until the GPU is lost (rockowitz/ddcutil#629).
static LIBRARY: Mutex<Option<Library>> = Mutex::new(None);

impl Monitor {
    /// None for a built-in panel.
    pub fn new(output: &Output, all: &[Output]) -> Option<Self> {
        let edid = output.edid().filter(|_| !output.internal())?;
        let same = all.iter().filter(|o| o.edid() == Some(edid));
        Some(Self {
            place: Place {
                connector: output.name.clone(),
                bus: output.bus(),
                edid: edid.get(..128)?.to_vec(),
                unique: same.count() == 1,
            },
            inputs: None,
            control_max: [100; 2],
        })
    }

    /// Whether it is known to answer. If not, this asks it, and the displays are enumerated again
    /// if it does.
    pub fn answers(&self) -> bool {
        let mut search = SEARCH.lock().unwrap();
        if search.answering.contains(&self.place) {
            return true;
        }
        search.silent.retain(|s| s.1.elapsed() < SILENT_FOR);
        if search.silent.iter().any(|s| s.0 == self.place) {
            return false;
        }
        if !search.wanted.contains(&self.place) {
            search.wanted.push(self.place.clone());
        }
        if !std::mem::replace(&mut search.running, true) {
            std::thread::spawn(detect);
        }
        false
    }

    pub fn controls(&mut self) -> Result<Controls> {
        open(&self.place, |library, handle| {
            let inputs = self.inputs.get_or_insert_with(|| {
                let capabilities = library.capabilities(handle);
                capabilities.map_or_else(Vec::new, |c| inputs(&c))
            });
            let mut level = |code, slot: usize| {
                let (current, most) = library.read(handle, code).ok().filter(|r| r.1 > 0)?;
                self.control_max[slot] = most;
                Some(percent(current, most))
            };
            Ok(Controls {
                contrast: level(VCP_CONTRAST, 0),
                volume: level(VCP_VOLUME, 1),
                input: library.read(handle, VCP_INPUT).ok().map(|r| r.0 & 0xff),
                inputs: inputs.clone(),
            })
        })
    }

    pub fn set_control(&self, code: u8, value: u32) -> Result<()> {
        let raw = match code {
            VCP_CONTRAST => raw(value, self.control_max[0]),
            VCP_VOLUME => raw(value, self.control_max[1]),
            _ => value,
        };
        open(&self.place, |library, handle| {
            library.write(handle, code, raw)
        })
    }
}

/// Looks for the wanted monitors.
fn detect() {
    let mut found = false;
    // The library detects the monitors by itself when it is first asked for them.
    let mut detected = LIBRARY.lock().unwrap().is_none();
    loop {
        let wanted = {
            let mut search = SEARCH.lock().unwrap();
            if search.wanted.is_empty() {
                search.running = false;
                break;
            }
            std::mem::take(&mut search.wanted)
        };
        let mut library = LIBRARY.lock().unwrap();
        if library.is_none() {
            *library = Library::load();
        }
        let Some(library) = &*library else { continue };
        let answers = |place: &Place| library.find(place).is_some();
        if !detected && !wanted.iter().all(answers) {
            unsafe { (library.redetect)() };
            detected = true;
        }
        let (answering, silent): (Vec<_>, Vec<_>) = wanted.into_iter().partition(answers);
        found |= !answering.is_empty();
        let mut search = SEARCH.lock().unwrap();
        search.answering.extend(answering);
        let now = Instant::now();
        search.silent.extend(silent.into_iter().map(|s| (s, now)));
    }
    if found {
        defer(crate::reenumerate);
    }
}

/// Runs `f` with an open monitor. Other threads wait, whichever monitor they want.
fn open<T>(place: &Place, f: impl FnOnce(&Library, *mut c_void) -> Result<T>) -> Result<T> {
    let library = LIBRARY.lock().unwrap();
    let library = library.as_ref().ok_or("no libddcutil")?;
    let display = library.find(place).ok_or("the monitor is gone")?;
    let mut handle = null_mut();
    check(unsafe { (library.open)(display, true, &mut handle) })?;
    let result = f(library, handle);
    unsafe { (library.close)(handle) };
    result
}

fn check(status: c_int) -> Result<()> {
    match status {
        0 => Ok(()),
        _ => Err(format!("ddcutil error {status}").into()),
    }
}

/// DDCA_Display_Info.
#[repr(C)]
struct Info {
    marker: [u8; 4],
    number: c_int,
    /// 0 for I2C.
    mode: c_int,
    bus: c_int,
    usb: [c_int; 2],
    maker: [u8; 4],
    model: [u8; 14],
    serial: [u8; 14],
    product: u16,
    edid: [u8; 128],
    version: [u8; 2],
    display: *mut c_void,
}

/// DDCA_Display_Info_List.
#[repr(C)]
struct InfoList {
    count: c_int,
    infos: [Info; 0],
}

/// DDCA_Non_Table_Vcp_Value: the bytes of the maximum and of the current value.
#[repr(C)]
#[derive(Default)]
struct Value {
    max: [u8; 2],
    current: [u8; 2],
}

/// Functions of libddcutil, named without its prefix.
struct Library {
    redetect: unsafe extern "C" fn() -> c_int,
    list: unsafe extern "C" fn(bool, *mut *mut InfoList) -> c_int,
    free_list: unsafe extern "C" fn(*mut InfoList),
    open: unsafe extern "C" fn(*mut c_void, bool, *mut *mut c_void) -> c_int,
    close: unsafe extern "C" fn(*mut c_void) -> c_int,
    capabilities: unsafe extern "C" fn(*mut c_void, *mut *mut c_char) -> c_int,
    read: unsafe extern "C" fn(*mut c_void, u8, *mut Value) -> c_int,
    write: unsafe extern "C" fn(*mut c_void, u8, u8, u8) -> c_int,
}

impl Library {
    fn load() -> Option<Self> {
        const LOG_ERRORS: c_int = 3;
        // SAFETY: the types are those of ddcutil_c_api.h, and the library stays loaded.
        unsafe {
            let library = ManuallyDrop::new(libloading::Library::new("libddcutil.so.5").ok()?);
            let init: unsafe extern "C" fn(*const c_char, c_int, c_int) -> c_int =
                *library.get(b"ddca_init").ok()?;
            let loaded = Self {
                redetect: *library.get(b"ddca_redetect_displays").ok()?,
                list: *library.get(b"ddca_get_display_info_list2").ok()?,
                free_list: *library.get(b"ddca_free_display_info_list").ok()?,
                open: *library.get(b"ddca_open_display2").ok()?,
                close: *library.get(b"ddca_close_display").ok()?,
                capabilities: *library.get(b"ddca_get_capabilities_string").ok()?,
                read: *library.get(b"ddca_get_non_table_vcp_value").ok()?,
                write: *library.get(b"ddca_set_non_table_vcp_value").ok()?,
            };
            (init(null(), LOG_ERRORS, 0) == 0).then_some(loaded)
        }
    }

    /// The library's reference to a monitor, if it answers.
    fn find(&self, place: &Place) -> Option<*mut c_void> {
        // SAFETY: the list has `count` entries until it is freed.
        unsafe {
            let mut list = null_mut();
            if (self.list)(false, &mut list) != 0 || list.is_null() {
                return None;
            }
            let count = (*list).count.max(0) as usize;
            let infos = std::slice::from_raw_parts((&raw const (*list).infos).cast(), count);
            let mut same = infos
                .iter()
                .filter(|i: &&Info| i.mode == 0 && i.edid[..] == place.edid[..]);
            let on_bus = |i: &&Info| Some(i.bus) == place.bus;
            let found = same.clone().find(on_bus);
            let display = found
                .or(same.next().filter(|_| place.unique))
                .map(|i| i.display);
            (self.free_list)(list);
            display
        }
    }

    fn capabilities(&self, handle: *mut c_void) -> Option<String> {
        let mut text = null_mut();
        // SAFETY: the library allocates the string and leaves it to the caller.
        unsafe {
            if (self.capabilities)(handle, &mut text) != 0 || text.is_null() {
                return None;
            }
            let copy = CStr::from_ptr(text).to_string_lossy().into_owned();
            libc::free(text.cast());
            Some(copy)
        }
    }

    /// Returns the raw (current, max) value.
    fn read(&self, handle: *mut c_void, code: u8) -> Result<(u32, u32)> {
        let mut value = Value::default();
        check(unsafe { (self.read)(handle, code, &mut value) })?;
        let number = |bytes| u32::from(u16::from_be_bytes(bytes));
        Ok((number(value.current), number(value.max)))
    }

    fn write(&self, handle: *mut c_void, code: u8, raw: u32) -> Result<()> {
        let [high, low] = (raw as u16).to_be_bytes();
        check(unsafe { (self.write)(handle, code, high, low) })
    }
}
