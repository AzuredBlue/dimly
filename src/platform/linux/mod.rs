//! KDE Plasma on Wayland, mostly through D-Bus.

/// `registry_queue_init` keeps the list of globals itself, which leaves nothing to do here.
macro_rules! ignore_registry {
    ($state:ty) => {
        impl
            wayland_client::Dispatch<
                wayland_client::protocol::wl_registry::WlRegistry,
                wayland_client::globals::GlobalListContents,
            > for $state
        {
            fn event(
                _: &mut Self,
                _: &wayland_client::protocol::wl_registry::WlRegistry,
                _: wayland_client::protocol::wl_registry::Event,
                _: &wayland_client::globals::GlobalListContents,
                _: &wayland_client::Connection,
                _: &wayland_client::QueueHandle<Self>,
            ) {
            }
        }
    };
}

pub mod apps;
mod brightness;
mod buffers;
mod bus;
pub mod config;
mod ddc;
pub mod fonts;
pub mod hotkeys;
pub mod idle;
pub mod night_light;
mod outputs;
pub mod time;
pub mod tray;
pub mod window;

use crate::cli::{self, Launch};
use crate::{App, defer, open_flyout, restyle, with_app};
use std::cell::Cell;
use std::ffi::{c_int, c_void};
use std::ptr::{null, null_mut};
use std::time::Duration;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::zvariant::OwnedValue;

pub use brightness::enumerate;

/// The running instance's object. Trace builds use their own name so tests can run next to the
/// user's copy.
const INSTANCE: bus::Object = (
    if cfg!(feature = "trace") {
        "io.github.AzuredBlue.Dimly.Trace"
    } else {
        "io.github.AzuredBlue.Dimly"
    },
    "/io/github/AzuredBlue/Dimly",
    "io.github.AzuredBlue.Dimly",
);

const PORTAL: bus::Object = (
    "org.freedesktop.portal.Desktop",
    "/org/freedesktop/portal/desktop",
    "org.freedesktop.portal.Settings",
);
const LOGIN: bus::Object = (
    "org.freedesktop.login1",
    "/org/freedesktop/login1",
    "org.freedesktop.login1.Manager",
);
const TIME_ZONE: bus::Object = (
    "org.freedesktop.timedate1",
    "/org/freedesktop/timedate1",
    "org.freedesktop.DBus.Properties",
);
/// The namespace and key of the accent colour.
const ACCENT_COLOR: (&str, &str) = ("org.freedesktop.appearance", "accent-color");

thread_local! {
    /// Breeze's blue until the portal has been read.
    static ACCENT: Cell<slint::Color> =
        const { Cell::new(slint::Color::from_rgb_u8(0x3d, 0xae, 0xe9)) };
}

/// Prepares the process. Returns false if Dimly is already running, after passing the launch on
/// to it.
pub fn start(launch: &Launch, args: &[String]) -> bool {
    // Otherwise each of Dimly's few, mostly waiting threads gets a heap of its own.
    // SAFETY: there are no other threads yet.
    unsafe { libc::mallopt(libc::M_ARENA_MAX, 1) };
    quit_on_signals();
    let Ok(session) = bus::session() else {
        return true;
    };
    let owner = session.request_name_with_flags(INSTANCE.0, RequestNameFlags::DoNotQueue.into());
    if !matches!(
        owner,
        Err(zbus::Error::NameTaken) | Ok(RequestNameReply::Exists)
    ) {
        return true;
    }
    // An instance that is still starting does not answer yet.
    for _ in 0..50 {
        let sent = if let Launch::Command(_) = launch {
            // The running instance makes the change and does not open the flyout.
            bus::call(INSTANCE, "Command", &(args.join(" ")))
        } else {
            bus::call(INSTANCE, "Open", &())
        };
        if sent.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// Has Dimly quit in order when it is told to end, as at logout: KDE keeps the shortcuts of an app
/// that just disappears. Before other threads, which leave these signals to the one started here.
fn quit_on_signals() {
    // SAFETY: these fill the set, which is what the others read.
    let signals = unsafe {
        let mut signals = std::mem::zeroed();
        libc::sigemptyset(&mut signals);
        for signal in [libc::SIGHUP, libc::SIGINT, libc::SIGTERM] {
            let mut action: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, null(), &mut action);
            // As after `nohup`.
            if action.sa_sigaction != libc::SIG_IGN {
                libc::sigaddset(&mut signals, signal);
            }
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &signals, null_mut());
        signals
    };
    std::thread::spawn(move || {
        // SAFETY: the set is filled.
        let wait = || unsafe { libc::sigwait(&signals, &mut 0) };
        wait();
        // The second one ends Dimly at once.
        if slint::quit_event_loop().is_ok() {
            wait();
        }
        std::process::exit(1);
    });
}

/// What later launches call. It runs on another thread.
struct Instance;

#[zbus::interface(name = "io.github.AzuredBlue.Dimly")]
impl Instance {
    fn open(&self) {
        defer(open_flyout);
    }

    fn command(&self, args: &str) {
        if let Some(command) = cli::receive(args) {
            defer(move || with_app(|a| a.command(command)));
        }
    }
}

/// Starts receiving what needs the event loop.
pub fn listen() {
    config::add_to_menu();
    let _ = slint::set_xdg_app_id("dimly");
    if let Ok(session) = bus::session() {
        let _ = session.object_server().at(INSTANCE.1, Instance);
    }
    brightness::watch();
    watch_accent();
    hotkeys::watch();
    time::watch(|| with_app(App::reschedule_all));
    // Share one socket and executor between both system services.
    let system = zbus::blocking::Connection::system();
    bus::listen_on(
        system.clone(),
        bus::signal(TIME_ZONE, "PropertiesChanged"),
        |_| with_app(App::reschedule_all),
    );
    bus::listen_on(system, bus::signal(LOGIN, "PrepareForSleep"), |message| {
        // False after waking.
        if let Ok(false) = bus::read(&message) {
            #[cfg(feature = "trace")]
            crate::trace::event("wake");
            // Warmth is global. It need not wait for DDC enumeration.
            with_app(App::update_night_light);
            crate::display_changed();
        }
    });
}

/// Reads the accent colour, now and when it changes.
fn watch_accent() {
    let rule = bus::signal(PORTAL, "SettingChanged");
    bus::listen(rule, |message| {
        if let Ok((space, key, value)) = bus::read::<(String, String, OwnedValue)>(&message)
            && (&*space, &*key) == ACCENT_COLOR
        {
            set_accent(value);
        }
    });
    // On another thread, as the portal may have to start first.
    std::thread::spawn(|| {
        let read = bus::call(PORTAL, "ReadOne", &ACCENT_COLOR);
        if let Ok(value) = read.and_then(|reply| bus::read(&reply)) {
            defer(move || set_accent(value));
        }
    });
}

fn set_accent(value: OwnedValue) {
    // Outside 0-1 when the user has not chosen one.
    if let Ok((r, g, b)) = <(f64, f64, f64)>::try_from(value)
        && [r, g, b].iter().all(|c| (0. ..=1.).contains(c))
    {
        let [r, g, b] = [r, g, b].map(|c| (c * 255.).round() as u8);
        ACCENT.set(slint::Color::from_rgb_u8(r, g, b));
        restyle();
    }
}

pub fn accent() -> slint::Color {
    ACCENT.get()
}

/// As Plasma's own shortcut does; any input turns them on again.
pub fn turn_off_displays() {
    std::thread::spawn(|| {
        let power = (
            "org.kde.kglobalaccel",
            "/component/org_kde_powerdevil",
            "org.kde.kglobalaccel.Component",
        );
        let _ = bus::call(power, "invokeShortcut", &("Turn Off Screen"));
    });
}

/// Gives memory back while there are no windows: the heap's free pages, and the pages of the program
/// and its libraries that never change, which return from the files when used.
pub fn trim_memory() {
    fonts::unload();
    // SAFETY: `drop_pages` is right for each file, and keeps nothing.
    unsafe {
        libc::malloc_trim(0);
        libc::dl_iterate_phdr(Some(drop_pages), null_mut());
    }
}

unsafe extern "C" fn drop_pages(file: *mut libc::dl_phdr_info, _: usize, _: *mut c_void) -> c_int {
    // SAFETY: the loader describes a file that stays loaded meanwhile. A part that cannot be written
    // to was not relocated either, so the file has the same content.
    unsafe {
        let file = &*file;
        let page = libc::sysconf(libc::_SC_PAGESIZE) as u64;
        let parts = std::slice::from_raw_parts(file.dlpi_phdr, file.dlpi_phnum.into());
        for p in parts {
            if p.p_type == libc::PT_LOAD && p.p_flags & libc::PF_W == 0 {
                let from = file.dlpi_addr + p.p_vaddr;
                let start = from - from % page;
                let length = (from - start + p.p_memsz) as usize;
                libc::madvise(start as *mut c_void, length, libc::MADV_DONTNEED);
            }
        }
    }
    0
}

pub fn open_url(url: &str) {
    let mut open = std::process::Command::new("xdg-open");
    open.arg(url);
    std::thread::spawn(move || open.status());
}

/// Only Windows needs this.
pub fn attach_console() {}
