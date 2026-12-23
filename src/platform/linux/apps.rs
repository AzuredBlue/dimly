//! KWin tells Plasma's own tools about every window, and apps outside a sandbox too. An app's name
//! is its application id, which is that of its desktop file.
use super::outputs::outputs;
use crate::platform::Rect;
use crate::{defer, with_app};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use wayland_backend::client::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_callback::WlCallback;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};
use wayland_protocols_plasma::plasma_window_management::client::org_kde_plasma_window::{
    self, OrgKdePlasmaWindow,
};
use wayland_protocols_plasma::plasma_window_management::client::org_kde_plasma_window_management::{
    self, OrgKdePlasmaWindowManagement, State,
};

/// A window counts as moved once it has stayed in place for this long.
const SETTLED: Duration = Duration::from_millis(200);

struct Window {
    proxy: OrgKdePlasmaWindow,
    app: String,
    pid: u32,
    /// Flags of `State`.
    state: u32,
    area: Rect,
    /// Whether KWin has told all of the above.
    known: bool,
}

impl Window {
    fn is(&self, state: State) -> bool {
        self.state & state as u32 != 0
    }

    fn own(&self) -> bool {
        self.pid == std::process::id()
    }
}

#[derive(Default)]
struct Windows {
    open: HashMap<ObjectId, Window>,
    /// The last one in front, other than Dimly's and Plasma's, until it is closed or minimized.
    front: Option<ObjectId>,
    /// When to tell the app about `front`, if it changed.
    due: Option<Instant>,
}

struct Watch {
    connection: Connection,
    queue: QueueHandle<Windows>,
    stopped: Arc<AtomicBool>,
}

thread_local! {
    static WATCH: RefCell<Option<Watch>> = const { RefCell::new(None) };
}

fn connect() -> Option<(Connection, EventQueue<Windows>)> {
    let connection = Connection::connect_to_env().ok()?;
    let (globals, queue) = registry_queue_init::<Windows>(&connection).ok()?;
    let _: OrgKdePlasmaWindowManagement = globals.bind(&queue.handle(), 13..=18, ()).ok()?;
    Some((connection, queue))
}

/// Why apps cannot have their own brightness.
pub fn error() -> Option<&'static str> {
    let denied = connect().is_none();
    denied.then_some("Not available: KWin does not let Dimly see other windows")
}

/// Starts or stops reporting the app in front.
pub fn watch(on: bool) {
    WATCH.with_borrow_mut(|watch| {
        if on && watch.is_none() {
            let Some((connection, queue)) = connect() else {
                return;
            };
            let stopped = Arc::new(AtomicBool::new(false));
            *watch = Some(Watch {
                connection,
                queue: queue.handle(),
                stopped: stopped.clone(),
            });
            std::thread::spawn(move || follow(queue, &stopped));
        } else if !on && let Some(watch) = watch.take() {
            watch.stopped.store(true, Ordering::Relaxed);
            // The reply wakes the thread.
            watch.connection.display().sync(&watch.queue, ());
            let _ = watch.connection.flush();
        }
    });
}

fn follow(mut queue: EventQueue<Windows>, stopped: &AtomicBool) {
    let mut windows = Windows::default();
    let mut told = None;
    while !stopped.load(Ordering::Relaxed) {
        if queue.dispatch_pending(&mut windows).is_err() || queue.flush().is_err() {
            return;
        }
        let wait = windows.due.map(|at| at - Instant::now());
        if wait == Some(Duration::ZERO) {
            windows.due = None;
            let front = windows.in_front();
            if told.replace(front.clone()) != Some(front.clone()) {
                defer(move || with_app(|a| a.app_in_front(front)));
            }
            continue;
        }
        let Some(read) = queue.prepare_read() else {
            continue;
        };
        let mut poll = libc::pollfd {
            fd: read.connection_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let timeout = wait.map_or(-1, |w| w.as_millis() as i32 + 1);
        // SAFETY: there is one descriptor, which stays open meanwhile.
        if unsafe { libc::poll(&mut poll, 1, timeout) } > 0 {
            // Fails if another thread was faster; if the connection ended, the next dispatch does.
            let _ = read.read();
        }
    }
}

impl Windows {
    /// The app in front and the output that shows its middle, or the nearest one.
    fn in_front(&self) -> Option<(String, String)> {
        let window = self.open.get(self.front.as_ref()?)?;
        let Rect {
            left,
            top,
            right,
            bottom,
        } = window.area;
        let (x, y) = ((left + right) / 2, (top + bottom) / 2);
        let away = |v: i32, from: i32, to: i32| i64::from((from - v).max(v - to + 1).max(0)).pow(2);
        let output = outputs().into_iter().min_by_key(|o| {
            away(x, o.area.left, o.area.right) + away(y, o.area.top, o.area.bottom)
        })?;
        Some((window.app.clone(), output.name))
    }

    fn changed(&mut self, id: ObjectId) {
        let window = &self.open[&id];
        let is_front = self.front.as_ref() == Some(&id);
        if !window.known {
        } else if is_front {
            let gone = window.is(State::Minimized);
            let settled = if gone { Duration::ZERO } else { SETTLED };
            self.due = Some(Instant::now() + settled);
            self.front = self.front.take().filter(|_| !gone);
        } else if window.is(State::Active) && !window.own() && !window.app.ends_with("plasmashell")
        {
            self.front = Some(id);
            self.due = Some(Instant::now());
        }
    }
}

/// `watch` reports it once KWin has told, and again when it changes.
pub fn in_front() -> Option<Option<(String, String)>> {
    None
}

fn open_windows() -> Option<(Connection, Windows)> {
    let (connection, mut queue) = connect()?;
    let mut windows = Windows::default();
    // Their names, then what they are.
    for _ in 0..2 {
        queue.roundtrip(&mut windows).ok()?;
    }
    Some((connection, windows))
}

/// The apps with a window on the taskbar, other than Dimly.
pub fn running() -> Vec<String> {
    let windows = open_windows().map(|(_, windows)| windows.open);
    let shown = windows.into_iter().flat_map(HashMap::into_values);
    let shown = shown.filter(|w| !w.own() && !w.is(State::Skiptaskbar) && !w.app.is_empty());
    let apps: BTreeSet<String> = shown.map(|w| w.app).collect();
    apps.into_iter().collect()
}

/// Brings Dimly's own window to the front, which Wayland leaves to KWin.
pub fn focus() {
    let Some((connection, windows)) = open_windows() else {
        return;
    };
    let own = |w: &&Window| w.own() && !w.is(State::Skiptaskbar);
    if let Some(window) = windows.open.values().find(own) {
        let active = State::Active as u32;
        window
            .proxy
            .set_state(active | State::Minimized as u32, active);
        // KWin drops what it has not read yet once the connection closes.
        let _ = connection.roundtrip();
    }
}

impl Dispatch<OrgKdePlasmaWindowManagement, ()> for Windows {
    fn event(
        windows: &mut Self,
        manager: &OrgKdePlasmaWindowManagement,
        event: org_kde_plasma_window_management::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if let org_kde_plasma_window_management::Event::WindowWithUuid { uuid, .. } = event {
            let proxy = manager.get_window_by_uuid(uuid, queue, ());
            let window = Window {
                proxy: proxy.clone(),
                app: String::new(),
                pid: 0,
                state: 0,
                area: Rect {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                known: false,
            };
            windows.open.insert(proxy.id(), window);
        }
    }
}

impl Dispatch<OrgKdePlasmaWindow, ()> for Windows {
    fn event(
        windows: &mut Self,
        proxy: &OrgKdePlasmaWindow,
        event: org_kde_plasma_window::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use org_kde_plasma_window::Event;
        let id = proxy.id();
        let Some(window) = windows.open.get_mut(&id) else {
            return;
        };
        match event {
            Event::AppIdChanged { app_id } => window.app = app_id.to_lowercase(),
            Event::PidChanged { pid } => window.pid = pid,
            Event::StateChanged { flags } => window.state = flags,
            Event::Geometry {
                x,
                y,
                width,
                height,
            } => {
                window.area = Rect {
                    left: x,
                    top: y,
                    right: x + width as i32,
                    bottom: y + height as i32,
                }
            }
            Event::InitialState => window.known = true,
            Event::Unmapped => {
                proxy.destroy();
                windows.open.remove(&id);
                if windows.front.take_if(|front| *front == id).is_some() {
                    windows.due = Some(Instant::now());
                }
                return;
            }
            _ => return,
        }
        windows.changed(id);
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Windows {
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

delegate_noop!(Windows: ignore WlCallback);
