//! The app with in-memory displays and no windows. Nothing here may save the settings, which are the
//! user's.
use super::*;
use crate::display::{Brightness, Display, Result};
use std::sync::{Arc, Mutex};

/// A monitor's own brightness, which outlasts Dimly's handles to it.
#[derive(Clone)]
pub struct Monitor(Arc<Mutex<u32>>);

impl Monitor {
    pub fn new(level: u32) -> Self {
        Self(Arc::new(Mutex::new(level)))
    }

    pub fn display(&self, id: &str) -> Display {
        Display {
            id: id.into(),
            name: id.into(),
            monitor: id.into(),
            backend: Box::new(self.clone()),
        }
    }

    /// Waits for the worker to bring it to a level.
    #[track_caller]
    fn reaches(&self, level: u32) {
        let until = Instant::now() + Duration::from_secs(2);
        while *self.0.lock().unwrap() != level && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(*self.0.lock().unwrap(), level);
    }
}

impl Brightness for Monitor {
    fn get(&mut self) -> Result<u32> {
        Ok(*self.0.lock().unwrap())
    }

    fn set(&mut self, percent: u32) -> Result<()> {
        *self.0.lock().unwrap() = percent;
        Ok(())
    }
}

/// Gives every test the same time zone, once, as others may be reading it.
pub fn set_time_zone() {
    static SET: std::sync::Once = std::sync::Once::new();
    // SAFETY: tests that use the time zone wait here first.
    SET.call_once(|| unsafe { std::env::set_var("TZ", "Europe/Berlin") });
}

/// Starts the app with displays "a", "b"... that have been read.
pub fn start(monitors: &[&Monitor]) {
    set_time_zone();
    let ids = ["a", "b"];
    let displays = monitors.iter().zip(ids).map(|(m, id)| m.display(id));
    let mut entries = entries(displays.collect(), &[], &HashMap::new());
    for (e, m) in entries.iter_mut().zip(monitors) {
        e.value = Some(*m.0.lock().unwrap());
    }
    COMPLETE.set(Some(true));
    APP.set(Some(App {
        entries,
        config: Config {
            idle_level: 20,
            ..Default::default()
        },
        ..Default::default()
    }));
}

/// Waits for a display's monitor to reach a level and passes on its worker's reply, which needs the
/// event loop.
#[track_caller]
fn answers(i: usize, monitor: &Monitor, level: u32) {
    monitor.reaches(level);
    on_brightness(with_app(|a| a.entries[i].key), Some(level));
}

fn front(app: &str, monitor: &str) {
    with_app(|a| a.app_in_front(Some((app.into(), monitor.into()))));
}

#[test]
fn a_monitor_gone_while_dimmed_comes_back_at_its_level() {
    let m = Monitor::new(80);
    start(&[&m]);
    with_app(|a| a.dim(true));
    answers(0, &m, 20);
    // It disconnects as the displays turn off, and input wakes them before it is back.
    rebuild(Vec::new(), true);
    with_app(App::reset_idle);
    rebuild(vec![m.display("a")], true);
    m.reaches(80);
}

#[test]
fn a_monitor_that_comes_back_is_still_held_by_the_user() {
    let m = Monitor::new(80);
    start(&[&m]);
    with_app(|a| a.set_manual(&[0], 35));
    answers(0, &m, 35);
    rebuild(Vec::new(), false);
    rebuild(vec![m.display("a")], true);
    with_app(|a| {
        assert_eq!(a.entries[0].value, Some(35));
        assert!(a.entries[0].held_at.is_some());
    });
}

#[test]
fn idle_dims_a_display_an_app_holds_above_the_limit() {
    let m = Monitor::new(10);
    start(&[&m]);
    with_app(|a| a.config.apps.push(("game".into(), 80)));
    front("game", "a");
    m.reaches(80);
    with_app(|a| a.dim(true));
    m.reaches(20);
    with_app(App::reset_idle);
    m.reaches(80);
}

#[test]
fn a_command_waits_for_displays_not_found_yet() {
    let m = Monitor::new(50);
    start(&[]);
    COMPLETE.set(Some(false));
    let cli::Launch::Command(command) = cli::parse(&["--set".into(), "40".into()]) else {
        panic!();
    };
    with_app(|a| a.command(command));
    rebuild(vec![m.display("a")], true);
    with_app(|a| {
        a.entries[0].value = Some(50);
        a.run_pending();
    });
    m.reaches(40);
}

#[test]
fn linked_displays_change_from_the_level_an_app_holds_them_at() {
    let (a, b) = (Monitor::new(40), Monitor::new(40));
    start(&[&a, &b]);
    with_app(|a| {
        a.config.linked = true;
        a.linked_value = Some(40);
        a.config.apps.push(("game".into(), 80));
    });
    front("game", "a");
    b.reaches(80);
    with_app(|a| assert_eq!(a.row(&[0, 1]).value, 80));
}

#[test]
fn quitting_gives_back_the_level_an_app_replaced() {
    let m = Monitor::new(40);
    start(&[&m]);
    with_app(|a| a.config.apps.push(("game".into(), 80)));
    front("game", "a");
    answers(0, &m, 80);
    assert!(with_app(App::release));
    m.reaches(40);
    assert!(!with_app(App::release));
}

#[test]
fn hiding_a_display_ends_an_apps_hold_on_it() {
    let m = Monitor::new(40);
    start(&[&m]);
    with_app(|a| a.config.apps.push(("game".into(), 80)));
    front("game", "a");
    m.reaches(80);
    with_app(|a| a.rehold(|a| a.config.display_mut("a").hidden = true));
    m.reaches(40);
}

#[test]
fn a_hidden_display_does_not_take_the_level_of_an_app() {
    let (a, b) = (Monitor::new(40), Monitor::new(40));
    start(&[&a, &b]);
    with_app(|a| {
        a.config.app_monitor_only = false;
        a.config.display_mut("b").hidden = true;
        a.config.apps.push(("game".into(), 80));
    });
    front("game", "a");
    a.reaches(80);
    with_app(|a| {
        a.set_manual(&[0], 85);
        assert_eq!(a.entries[1].value, Some(40));
    });
}

#[test]
fn small_wheel_movements_add_up_to_notches() {
    let mut rest = 0;
    let steps = [40, 40, 40, -30, -90, 250].map(|delta| notches(&mut rest, delta));
    assert_eq!((steps, rest), ([0, 0, 1, 0, -1, 2], 0));
}

#[test]
fn a_faster_wheel_moves_evenly() {
    // Plasma's scroll speed makes each notch larger, here 1.5 times.
    let mut rest = 0;
    let steps = [180, 180, 180, -180, -180].map(|delta| notches(&mut rest, delta));
    assert_eq!(steps, [1, 1, 1, -1, -1]);
}

#[test]
fn one_wheel_step_resets_idle_once_for_all_ready_rows() {
    let (a, b) = (Monitor::new(40), Monitor::new(60));
    start(&[&a, &b]);
    with_app(|app| {
        app.config.linked = false;
        let generation = app.idle.generation;
        app.adjust_rows(|v| v + 3);
        assert_eq!(app.idle.generation, generation + 1);
        assert_eq!(app.entries[0].held_at, app.entries[1].held_at);
    });
    a.reaches(43);
    b.reaches(63);
}
