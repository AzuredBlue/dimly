//! What Slint does not do for windows: Wayland lets apps neither place their windows nor keep them on
//! top, which KWin's Plasma shell does. Positions are in KWin's logical coordinates.
use super::bus;
use super::outputs::{Output, outputs};
use crate::platform::Rect;
use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::winit::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use slint::winit_030::winit::window::{Icon, Window, WindowAttributes};
use slint::{ComponentHandle, PhysicalPosition};
use std::cell::{Cell, OnceCell, RefCell};
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1 as ShortcutsInhibitManager,
    zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1 as ShortcutsInhibitor,
};
use wayland_protocols_plasma::plasma_shell::client::org_kde_plasma_shell::OrgKdePlasmaShell;
use wayland_protocols_plasma::plasma_shell::client::org_kde_plasma_surface::{
    OrgKdePlasmaSurface, Role,
};

pub fn popup_attributes(a: WindowAttributes) -> WindowAttributes {
    a.with_resizable(false)
}

/// For each window, before it is shown. The renderer only repaints what changed, and takes its buffers
/// for intact after a resize, which leaves the new part black. It repaints everything while there is
/// a notifier.
pub fn prepare(window: &slint::Window) {
    let _ = window.set_rendering_notifier(|_, _| {});
}

/// The Plasma shell, and what turns shortcuts off, on winit's connection.
struct Shell {
    connection: Connection,
    queue: RefCell<EventQueue<State>>,
    shell: OrgKdePlasmaShell,
    shortcuts: Option<(ShortcutsInhibitManager, WlSeat)>,
}

struct State;

thread_local! {
    /// Bound once and never dropped: the protocol cannot destroy it, and its queue must not outlive
    /// winit's connection.
    static SHELL: OnceCell<Option<&'static Shell>> = const { OnceCell::new() };
    /// While shortcuts are off.
    static CAPTURE: RefCell<Option<ShortcutsInhibitor>> = const { RefCell::new(None) };
}

impl Shell {
    fn get(window: &Window) -> Option<&'static Self> {
        let bind = || {
            let RawDisplayHandle::Wayland(display) = window.display_handle().ok()?.as_raw() else {
                return None;
            };
            // SAFETY: winit's display lives as long as the event loop, which only ends with Dimly.
            let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
            let connection = Connection::from_backend(backend);
            let (globals, queue) = registry_queue_init::<State>(&connection).ok()?;
            let shell = globals.bind(&queue.handle(), 8..=8, ()).ok()?;
            let manager = globals.bind(&queue.handle(), 1..=1, ()).ok();
            let seat = globals.bind(&queue.handle(), 1..=1, ()).ok();
            Some(&*Box::leak(Box::new(Self {
                connection,
                queue: RefCell::new(queue),
                shell,
                shortcuts: manager.zip(seat),
            })))
        };
        SHELL.with(|s| *s.get_or_init(bind))
    }

    fn wl_surface(&self, window: &Window) -> Option<WlSurface> {
        let RawWindowHandle::Wayland(handle) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        // SAFETY: it is the window's wl_surface.
        let id = unsafe {
            ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()).ok()?
        };
        WlSurface::from_id(&self.connection, id).ok()
    }

    /// Makes `window` a Plasma window at a place. Before its first frame.
    fn surface(
        &self,
        window: &Window,
        at: PhysicalPosition,
        r: Role,
    ) -> Option<OrgKdePlasmaSurface> {
        let surface = self.wl_surface(window)?;
        let mut queue = self.queue.borrow_mut();
        // The registry's events since the last popup.
        let _ = queue.dispatch_pending(&mut State);
        let plasma = self.shell.get_surface(&surface, &queue.handle(), ());
        plasma.set_role(r as u32);
        plasma.set_position(at.x, at.y);
        plasma.set_skip_taskbar(1);
        plasma.set_skip_switcher(1);
        Some(plasma)
    }
}

/// The place of an open popup.
pub struct Popup {
    role: Role,
    position: Cell<PhysicalPosition>,
    moved: Cell<bool>,
    /// From the window's first event until the popup closes.
    surface: OnceCell<Option<OrgKdePlasmaSurface>>,
}

impl Popup {
    /// Shows `ui` in place, with the focus and above other windows and the panel.
    pub fn place<T: ComponentHandle>(ui: &T, position: PhysicalPosition) -> Self {
        Self::new(ui.window(), position, Role::Appletpopup)
    }

    /// Shows `ui` in place on top, taking neither focus nor clicks. KWin animates it, so it does not
    /// slide.
    pub fn slide<T: ComponentHandle>(ui: &T, position: PhysicalPosition, _: (i32, i32)) -> Self {
        Self::new(ui.window(), position, Role::Onscreendisplay)
    }

    fn new(window: &slint::Window, position: PhysicalPosition, role: Role) -> Self {
        prepare(window);
        Self {
            role,
            position: Cell::new(position),
            moved: Cell::new(false),
            surface: OnceCell::new(),
        }
    }

    pub fn on_event(&self, window: &slint::Window, event: &WindowEvent) {
        let created = self.surface.get().is_some();
        let surface = self.surface.get_or_init(|| {
            window
                .with_winit_window(|w| {
                    if self.role == Role::Onscreendisplay {
                        let _ = w.set_cursor_hittest(false);
                    }
                    Shell::get(w)?.surface(w, self.position.get(), self.role)
                })
                .flatten()
        });
        // KWin applies the position with the next frame, which has the new size.
        if created
            && let (WindowEvent::RedrawRequested, Some(surface)) = (event, surface)
            && self.moved.take()
        {
            let at = self.position.get();
            surface.set_position(at.x, at.y);
        }
    }

    /// Moves the popup; Slint resizes it.
    pub fn resize(&self, window: &slint::Window, at: PhysicalPosition, _: f32, _: f32) {
        self.position.set(at);
        self.moved.set(true);
        window.request_redraw();
    }

    pub fn stop(&self) {
        if let Some(Some(surface)) = self.surface.get() {
            surface.destroy();
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(State: OrgKdePlasmaShell);
delegate_noop!(State: OrgKdePlasmaSurface);
delegate_noop!(State: ignore WlSeat);
delegate_noop!(State: ShortcutsInhibitManager);
delegate_noop!(State: ignore ShortcutsInhibitor);

/// Whether combinations that are already shortcuts go to the window instead of running them.
pub fn capture_shortcuts(window: &slint::Window, on: bool) {
    let inhibit = |window: &Window| {
        let shell = Shell::get(window)?;
        let (manager, seat) = shell.shortcuts.as_ref()?;
        let surface = shell.wl_surface(window)?;
        let queue = shell.queue.borrow().handle();
        Some(manager.inhibit_shortcuts(&surface, seat, &queue, ()))
    };
    if let Some(old) = CAPTURE.take() {
        old.destroy();
    }
    if on {
        CAPTURE.set(window.with_winit_window(inhibit).flatten());
    }
}

fn holds(area: &Rect, x: i32, y: i32) -> bool {
    (area.left..area.right).contains(&x) && (area.top..area.bottom).contains(&y)
}

/// An output without its panels.
fn free_area(output: &Output) -> Rect {
    let struts = (
        "org.kde.plasmashell",
        "/StrutManager",
        "org.kde.PlasmaShell.StrutManager",
    );
    let free = bus::call(struts, "availableScreenRect", &(&output.name))
        .and_then(|reply| bus::read::<((i32, i32, i32, i32),)>(&reply));
    match free {
        Ok(((x, y, w, h),)) if w > 0 && h > 0 => Rect {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        },
        _ => output.area,
    }
}

/// Where on the desktop the pointer is, if it is at `x`,`y` of a panel as Plasma tells tray icons:
/// it multiplies the place in the output by the output's scale, or not, depending on a setting for
/// X11 apps. Otherwise the end of the output the pointer is on.
pub fn pointer(at: Option<(i32, i32)>) -> Option<Rect> {
    let kwin = ("org.kde.KWin", "/KWin", "org.kde.KWin");
    let name = bus::call(kwin, "activeOutputName", &())
        .and_then(|reply| bus::read::<String>(&reply))
        .unwrap_or_default();
    let outputs = outputs();
    let output = outputs
        .iter()
        .find(|o| o.name == name)
        .or(outputs.first())?;
    let Rect { left, top, .. } = output.area;
    let on_panel = at.and_then(|(x, y)| {
        let free = free_area(output);
        [output.scale(), 1.].into_iter().find_map(|scale| {
            let logical = |v: i32, from: i32| from + ((v - from) as f32 / scale) as i32;
            let (x, y) = (logical(x, left), logical(y, top));
            (holds(&output.area, x, y) && !holds(&free, x, y)).then_some((x, y))
        })
    });
    let (x, y) = on_panel.unwrap_or((output.area.right - 1, output.area.bottom - 1));
    Some(Rect {
        left: x,
        top: y,
        right: x + 1,
        bottom: y + 1,
    })
}

/// The work area of the output holding the tray icon, or else of the primary one, and the scale of
/// its units.
pub fn work_area(anchor: Option<Rect>) -> (Rect, f32) {
    let outputs = outputs();
    let output = anchor
        .and_then(|at| outputs.iter().find(|o| holds(&o.area, at.left, at.top)))
        .or(outputs.first());
    let none = Rect {
        left: 0,
        top: 0,
        right: 1280,
        bottom: 720,
    };
    (output.map_or(none, free_area), 1.0)
}

/// Whether the flyout goes to the left and to the top of the work area: next to the panel.
pub fn corner(anchor: Option<Rect>, work: &Rect) -> (bool, bool) {
    anchor.map_or((false, false), |at| {
        (at.left < work.left, at.top < work.top)
    })
}

/// Brings the settings window to the front.
pub fn focus(_: &slint::Window) {
    super::apps::focus();
}

/// KWin gives new windows the focus.
pub fn activate(_: &slint::Window) {}

/// The overlay is made so before its first frame.
pub fn pass_through(_: &slint::Window) {}

/// The overlay's layer keeps it on top.
pub fn raise(_: &slint::Window) {}

/// The taskbar takes the icon from the desktop file.
pub fn set_taskbar_icon(_: &slint::Window, _: Icon) {}

/// KWin colours title bars.
pub fn set_caption(_: &slint::Window, _: slint::Color) {}
