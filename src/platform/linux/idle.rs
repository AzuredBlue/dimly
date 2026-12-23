//! KWin tells when there has been no input for the set time: nothing is polled.
use super::bus;
use crate::{App, defer, with_app};
use std::cell::{OnceCell, RefCell};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    self, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;

/// A connection of its own, which a thread listens to.
struct Notifier {
    connection: Connection,
    queue: QueueHandle<State>,
    notifier: ExtIdleNotifierV1,
    seat: WlSeat,
    waiting: RefCell<Vec<ExtIdleNotificationV1>>,
}

struct State;

thread_local! {
    static NOTIFIER: OnceCell<Option<Notifier>> = const { OnceCell::new() };
}

/// What a notification is for. One left from before `App::reset_idle` has an old generation.
struct Wait {
    generation: u64,
    /// Whether the end of the wait dims, and not only input after it counts.
    dims: bool,
}

impl Notifier {
    fn new() -> Option<Self> {
        let connection = Connection::connect_to_env().ok()?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection).ok()?;
        let handle = queue.handle();
        let notifier = globals.bind(&handle, 1..=2, ()).ok()?;
        let seat = globals.bind(&handle, 1..=1, ()).ok()?;
        std::thread::spawn(move || while queue.blocking_dispatch(&mut State).is_ok() {});
        Some(Self {
            connection,
            queue: handle,
            notifier,
            seat,
            waiting: RefCell::default(),
        })
    }

    fn wait(&self, delay: u32, generation: u64) {
        self.stop();
        let wait = |dims| Wait { generation, dims };
        let mut waiting = self.waiting.borrow_mut();
        waiting.push(self.notifier.get_idle_notification(
            delay,
            &self.seat,
            &self.queue,
            wait(true),
        ));
        // KWin does not report input to the one above while an app keeps the displays on, which one
        // can start to do once they are dimmed. This one ignores such apps.
        if self.notifier.version() >= 2 {
            waiting.push(self.notifier.get_input_idle_notification(
                delay,
                &self.seat,
                &self.queue,
                wait(false),
            ));
        }
        let _ = self.connection.flush();
    }

    fn stop(&self) {
        self.waiting.take().iter().for_each(|w| w.destroy());
        let _ = self.connection.flush();
    }
}

impl Dispatch<ExtIdleNotificationV1, Wait> for State {
    fn event(
        _: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        &Wait { generation, dims }: &Wait,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled if dims => idled(generation),
            ext_idle_notification_v1::Event::Resumed => defer(move || {
                with_app(|a| {
                    if a.idle.generation == generation {
                        a.reset_idle();
                    }
                })
            }),
            _ => {}
        }
    }
}

/// Dims unless something is playing.
fn idled(generation: u64) {
    std::thread::spawn(move || {
        let active = crate::idle::playing();
        defer(move || {
            with_app(|a| {
                if a.idle.generation != generation {
                    return;
                }
                #[cfg(feature = "trace")]
                crate::trace::event(&format!("playback {active}"));
                if active {
                    a.reset_idle();
                } else {
                    a.dim(true);
                }
            })
        });
    });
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

delegate_noop!(State: ExtIdleNotifierV1);
delegate_noop!(State: ignore WlSeat);

/// Stops waiting for the input that ends the dimming.
pub fn stop() {
    NOTIFIER.with(|n| n.get().iter().flat_map(|n| *n).for_each(Notifier::stop));
}

impl App {
    /// Dims the displays once there has been no input for the set time from now on.
    pub fn check_idle(&mut self, _reset: bool) {
        let delay = self.config.idle_minutes * 60_000;
        #[cfg(feature = "trace")]
        let delay = if crate::idle::testing() { 500 } else { delay };
        NOTIFIER.with(|n| {
            if let Some(notifier) = n.get_or_init(Notifier::new) {
                notifier.wait(delay, self.idle.generation);
            }
        });
    }
}

pub fn playing() -> bool {
    media_active() || audio_active()
}

/// Whether a player says it is playing.
fn media_active() -> bool {
    let bus = (
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    );
    let names = bus::call(bus, "ListNames", &()).and_then(|r| bus::read::<Vec<String>>(&r));
    names.unwrap_or_default().iter().any(|name| {
        let player = (
            &**name,
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        );
        name.starts_with("org.mpris.MediaPlayer2.")
            && bus::get::<String>(player, "PlaybackStatus").is_ok_and(|s| s == "Playing")
    })
}

/// Whether there is a stream to any output, even a silent one.
fn audio_active() -> bool {
    let streams = std::process::Command::new("pactl")
        .args(["list", "sink-inputs"])
        .env("LC_ALL", "C")
        .output();
    streams.is_ok_and(|s| {
        String::from_utf8_lossy(&s.stdout)
            .lines()
            .any(|line| line.trim() == "Corked: no")
    })
}
