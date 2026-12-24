//! The tray icon is a StatusNotifierItem, which Plasma draws.
use super::config::base;
use super::window::pointer;
use crate::platform::Rect;
use crate::{defer, flyout, open_flyout, open_settings, osd, scroll, with_app};
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{MenuItem, StandardItem};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;

/// Without a dash: Plasma would cut the name there and find the app's logo first.
const ICON: &str = "dimlytray";
/// A wheel notch, as Plasma counts them.
const NOTCH: i32 = 120;

thread_local! {
    static TRAY: RefCell<Option<Handle<Tray>>> = const { RefCell::new(None) };
    /// Where the icon was last used.
    static CLICKED: Cell<Option<Rect>> = const { Cell::new(None) };
}

pub fn show() {
    let icons = base("XDG_RUNTIME_DIR", ".cache").join("dimly");
    let _ = std::fs::create_dir_all(&icons);
    let _ = std::fs::write(
        icons.join(ICON).with_extension("svg"),
        include_str!("tray.svg"),
    );
    let tray = Tray { icons, scrolled: 0 };
    // Plasma can start after Dimly at login, and restart.
    TRAY.set(tray.assume_sni_available(true).spawn().ok());
}

pub fn remove() {
    if let Some(tray) = TRAY.take() {
        tray.shutdown().wait();
    }
}

/// Where the tray icon is, which popups open near.
pub fn anchor() -> Option<Rect> {
    CLICKED.get()
}

/// Called on another thread.
struct Tray {
    /// The folder of its icon.
    icons: PathBuf,
    /// Less than a notch, as from touchpads.
    scrolled: i32,
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "dimly".into()
    }

    fn title(&self) -> String {
        "Dimly".into()
    }

    fn icon_name(&self) -> String {
        ICON.into()
    }

    fn icon_theme_path(&self) -> String {
        self.icons.to_string_lossy().into()
    }

    fn activate(&mut self, x: i32, y: i32) {
        #[cfg(feature = "trace")]
        crate::trace::event(&format!("tray click {x},{y}"));
        defer(move || clicked(x, y));
    }

    fn scroll(&mut self, delta: i32, orientation: ksni::Orientation) {
        #[cfg(feature = "trace")]
        crate::trace::event(&format!("tray scroll {delta} {orientation:?}"));
        if orientation == ksni::Orientation::Vertical {
            self.scrolled += delta;
            let notches = self.scrolled / NOTCH;
            self.scrolled %= NOTCH;
            if notches != 0 {
                defer(move || {
                    if !osd::is_open() {
                        CLICKED.set(pointer(None));
                    }
                    scroll(notches);
                });
            }
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let item = |label: &str, run: fn()| {
            StandardItem {
                label: label.into(),
                activate: Box::new(move |_: &mut Self| defer(run)),
                ..Default::default()
            }
            .into()
        };
        vec![
            item("Turn off displays", crate::turn_off_displays),
            item("Settings", open_settings),
            MenuItem::Separator,
            item("Exit", || {
                let _ = slint::quit_event_loop();
            }),
        ]
    }
}

/// Opens the flyout, or closes it: Plasma's panel does not take the focus from it.
fn clicked(x: i32, y: i32) {
    if flyout::is_open() {
        return flyout::close();
    }
    let recent = with_app(|a| {
        a.closed_at
            .is_some_and(|t| t.elapsed() < crate::REOPEN_GUARD)
    });
    if !recent {
        CLICKED.set(pointer(Some((x, y))));
        open_flyout();
    }
}
