//! Measurement hooks, only built with `--features trace`. Output goes to dimly-trace.log in the
//! temporary folder.
//! DIMLY_CYCLES=N opens and closes the flyout N times after startup.
//! DIMLY_SNAPSHOT=<file.bmp> saves the first flyout frame, rendered off-screen.
//! DIMLY_SETTINGS_SNAPSHOT=<file.bmp> opens the settings window at startup and saves its first frame.
//! DIMLY_SETTINGS_PAGE=n opens it on page n; DIMLY_SETTINGS_THEME=dark|light forces its colour scheme;
//! DIMLY_SETTINGS_CLOSE=1 closes it after the snapshot.
//! DIMLY_SET=<value> sets the first flyout row at startup.
//! DIMLY_ICON_SNAPSHOT=<file.bmp> saves the drawn tray icon, with its alpha channel, on Windows.
//! DIMLY_SCROLL=<notches> steps every row by that many wheel notches once the first values are read.
//! DIMLY_OSD_SNAPSHOT=<file.bmp> saves the first OSD frame.
//! DIMLY_CLOCK=HH:MM gives the schedule a fake clock starting then; DIMLY_CLOCK_SCALE=N runs it
//! N times as fast. DIMLY_MANUAL=HH:MM=value sets the first flyout row as the user would.
//! DIMLY_JUMP=HH:MM=HH:MM changes the fake clock at the first time, like a change of system time.
//! DIMLY_PACE_MS=<ms> is the wait between steps as Night Light catches up, instead of a second.
//! DIMLY_EXPAND=<row>[@ms] opens that flyout row's monitor controls, after ms; the snapshot waits
//! for them.
//! DIMLY_INPUT=<n> then picks its nth input.
//! DIMLY_FRONT=<exe>=<ms> brings that app to the front on the first fake display after startup,
//! steps every row by 5 halfway, brings it to the front again, and takes it away after ms.
use crate::display::{Brightness, Controls, Display, Result};
use crate::flyout;
use crate::ui::{Flyout, Osd};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Timer, Weak};
use std::io::Write;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

const CYCLE_INTERVAL: Duration = Duration::from_millis(1000);
const CYCLE_OPEN: Duration = Duration::from_millis(300);

/// The fake monitors' brightness, kept across enumerations like a real monitor's.
static FAKE_VALUES: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static FAKE_ENUMERATIONS: AtomicUsize = AtomicUsize::new(0);

/// DIMLY_FAKE_DISPLAYS=N replaces the real displays with N in-memory ones, so tests never touch
/// the user's monitors. DIMLY_FAKE_LATENCY_MS delays every call. DIMLY_FAKE_HANG=i makes every call
/// to display i after its first stall for DIMLY_FAKE_HANG_MS, or never return.
/// Every set is logged as "fake <i> set <value>", and every failed call as "fake <i> failed".
/// These take i[:n], display i in the first n enumerations or in all of them:
/// DIMLY_FAKE_MISSING leaves it out, and the enumeration reports itself incomplete;
/// DIMLY_FAKE_DEAD fails every call to it, like a monitor with DDC/CI off;
/// DIMLY_FAKE_STALE fails every call to it after the first, like a handle gone stale.
pub fn fake_displays() -> Option<(Vec<Display>, bool)> {
    let n: usize = std::env::var("DIMLY_FAKE_DISPLAYS").ok()?.parse().ok()?;
    let var = |name| std::env::var(name).ok().and_then(|v| v.parse().ok());
    let latency = Duration::from_millis(var("DIMLY_FAKE_LATENCY_MS").unwrap_or(0));
    let hang = var("DIMLY_FAKE_HANG").map(|i| i as usize);
    let hang_for = var("DIMLY_FAKE_HANG_MS").map(Duration::from_millis);
    let enumeration = FAKE_ENUMERATIONS.fetch_add(1, Ordering::Relaxed) + 1;
    let hit = |name, i: usize| {
        let Ok(v) = std::env::var(name) else {
            return false;
        };
        let (display, until) = v.split_once(':').unwrap_or((&v, ""));
        display.parse() == Ok(i) && until.parse().map_or(true, |n: usize| enumeration <= n)
    };
    FAKE_VALUES.lock().unwrap().resize(n, 50);
    let displays: Vec<Display> = (0..n)
        .filter(|&i| !hit("DIMLY_FAKE_MISSING", i))
        .map(|i| Display {
            id: format!("fake#{i}"),
            name: format!("Fake display {}", i + 1),
            monitor: format!("fake{i}"),
            backend: Box::new(Fake {
                index: i,
                latency,
                hang: hang == Some(i),
                hang_for,
                dead: hit("DIMLY_FAKE_DEAD", i),
                stale: hit("DIMLY_FAKE_STALE", i),
                answered: false,
            }),
        })
        .collect();
    let complete = displays.len() == n;
    Some((displays, complete))
}

struct Fake {
    index: usize,
    latency: Duration,
    hang: bool,
    hang_for: Option<Duration>,
    dead: bool,
    stale: bool,
    answered: bool,
}

impl Fake {
    fn wait(&mut self) -> Result<()> {
        std::thread::sleep(self.latency);
        let answered = std::mem::replace(&mut self.answered, true);
        if self.hang && answered {
            match self.hang_for {
                Some(d) => std::thread::sleep(d),
                None => loop {
                    std::thread::park();
                },
            }
        }
        if self.dead || (self.stale && answered) {
            log(&format!("fake {} failed", self.index));
            return Err("fake failure".into());
        }
        Ok(())
    }
}

impl Brightness for Fake {
    fn get(&mut self) -> Result<u32> {
        self.wait()?;
        Ok(FAKE_VALUES.lock().unwrap()[self.index])
    }

    fn set(&mut self, percent: u32) -> Result<()> {
        self.wait()?;
        FAKE_VALUES.lock().unwrap()[self.index] = percent;
        let at = clock().map_or(String::new(), |t| {
            let s = t / 1000 % 86_400;
            format!(" at {:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
        });
        log(&format!("fake {} set {percent}{at}", self.index));
        Ok(())
    }

    fn has_controls(&self) -> bool {
        true
    }

    /// The first fake display has every control, the others contrast only.
    fn controls(&mut self) -> Result<Controls> {
        self.wait()?;
        let first = self.index == 0;
        Ok(Controls {
            contrast: Some(70),
            volume: first.then_some(30),
            inputs: if first {
                vec![0x0F, 0x11, 0x12]
            } else {
                Vec::new()
            },
            input: first.then_some(0x11),
        })
    }

    fn set_control(&mut self, code: u8, value: u32) -> Result<()> {
        self.wait()?;
        log(&format!("fake {} control {code:#04x} {value}", self.index));
        Ok(())
    }
}

/// DIMLY_TRACE_EVENTS=1 also logs events, such as display changes, enumerations, worker results
/// and the overlay, with the wall clock in milliseconds.
pub fn event(event: &str) {
    if std::env::var_os("DIMLY_TRACE_EVENTS").is_some() {
        let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        log(&format!(
            "{event} @{}",
            time.unwrap_or_default().as_millis()
        ));
    }
}

fn parse_time(s: &str) -> Option<i64> {
    let (h, m) = s.split_once(':')?;
    Some((h.parse::<i64>().ok()? * 60 + m.parse::<i64>().ok()?) * 60_000)
}

/// Added to the scaled time since the first reading; moved by DIMLY_JUMP.
static CLOCK_BASE: AtomicI64 = AtomicI64::new(0);

/// The fake local time in milliseconds, if DIMLY_CLOCK is set.
pub fn clock() -> Option<i64> {
    static START: OnceLock<Option<Instant>> = OnceLock::new();
    let start = (*START.get_or_init(|| {
        let time = parse_time(&std::env::var("DIMLY_CLOCK").ok()?)?;
        // Keep the current season and time zone for solar events.
        let today = crate::platform::time::now().div_euclid(86_400_000);
        CLOCK_BASE.store(today * 86_400_000 + time, Ordering::Relaxed);
        Some(Instant::now())
    }))?;
    Some(CLOCK_BASE.load(Ordering::Relaxed) + start.elapsed().as_millis() as i64 * clock_scale())
}

pub fn clock_scale() -> i64 {
    std::env::var("DIMLY_CLOCK_SCALE")
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|&s| s > 0)
        .unwrap_or(1)
}

/// Runs DIMLY_MANUAL and DIMLY_JUMP at their fake times.
pub fn hooks() {
    let at = |name| {
        let var = std::env::var(name).ok()?;
        let (time, arg) = var.split_once('=')?;
        let wait = (parse_time(time)? - clock()? % 86_400_000).rem_euclid(86_400_000);
        Some((
            Duration::from_millis((wait / clock_scale()) as u64),
            arg.to_string(),
        ))
    };
    if let Some((wait, value)) = at("DIMLY_MANUAL")
        && let Ok(value) = value.parse()
    {
        Timer::single_shot(wait, move || {
            log(&format!("manual {value}"));
            crate::with_app(|a| {
                let groups = a.groups();
                a.set_manual(&groups[0], value);
            });
        });
    }
    if let Some((wait, to)) = at("DIMLY_JUMP")
        && let Some(to) = parse_time(&to)
    {
        Timer::single_shot(wait, move || {
            log("clock jump");
            let now = clock().unwrap_or(0);
            CLOCK_BASE.fetch_add(to - now % 86_400_000, Ordering::Relaxed);
            crate::with_app(crate::App::reschedule_all);
        });
    }
}

pub fn log(line: &str) {
    let path = std::env::temp_dir().join("dimly-trace.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = f.write_all(format!("{line}\n").as_bytes());
    }
}

pub fn osd_shown(ui: &Osd) {
    if let Ok(path) = std::env::var("DIMLY_OSD_SNAPSHOT")
        && let Ok(image) = ui.window().take_snapshot()
    {
        let _ = save_bmp(&path, &image);
    }
}

pub fn scroll() -> Option<i32> {
    std::env::var("DIMLY_SCROLL").ok()?.parse().ok()
}

pub fn cycles() -> u32 {
    std::env::var("DIMLY_CYCLES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

/// Opens the flyout `left` more times.
pub fn cycle(left: u32) {
    if left > 0 {
        Timer::single_shot(CYCLE_INTERVAL, move || {
            crate::defer(crate::open_flyout);
            cycle(left - 1);
        });
    }
}

/// Called on the first resize; the timer runs once the window is visible with its first frame.
pub fn shown(start: Instant, ui: Weak<Flyout>) {
    Timer::single_shot(Duration::ZERO, move || {
        let Some(flyout) = ui.upgrade() else { return };
        let visible = flyout
            .window()
            .with_winit_window(|w| w.is_visible())
            .flatten();
        log(&format!(
            "open {:.1} ms visible={visible:?}",
            start.elapsed().as_secs_f64() * 1000.0
        ));
        let var = std::env::var("DIMLY_EXPAND").unwrap_or_default();
        let (row, after) = var.split_once('@').unwrap_or((&var, "0"));
        let expand: Option<usize> = row.parse().ok();
        let after = after.parse().unwrap_or(0);
        if let Some(row) = expand {
            Timer::single_shot(Duration::from_millis(after), move || {
                crate::toggle_panel(row)
            });
        }
        // DIMLY_HOVER=x,y/x,yc moves through logical points. Suffixes
        // d, u and c press, release and click the left mouse button.
        let interval = std::env::var("DIMLY_HOVER_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(400);
        let hover: Vec<(slint::LogicalPosition, char)> = std::env::var("DIMLY_HOVER")
            .unwrap_or_default()
            .split('/')
            .filter_map(|p| {
                let action = p.chars().last()?;
                let (x, y) = p.trim_end_matches(['c', 'd', 'u']).split_once(',')?;
                let position = slint::LogicalPosition::new(x.parse().ok()?, y.parse().ok()?);
                Some((position, action))
            })
            .collect();
        for (n, &(position, action)) in hover.iter().enumerate() {
            let ui = flyout.as_weak();
            Timer::single_shot(Duration::from_millis(n as u64 * interval), move || {
                use slint::platform::{PointerEventButton, WindowEvent};
                let Some(flyout) = ui.upgrade() else { return };
                let window = flyout.window();
                window.dispatch_event(WindowEvent::PointerMoved { position });
                let button = PointerEventButton::Left;
                if matches!(action, 'c' | 'd') {
                    window.dispatch_event(WindowEvent::PointerPressed { position, button });
                }
                if matches!(action, 'c' | 'u') {
                    window.dispatch_event(WindowEvent::PointerReleased { position, button });
                }
                log(&format!("hover {},{} {action}", position.x, position.y));
            });
        }
        let mut delay = Duration::from_millis(if expand.is_some() { after + 500 } else { 0 });
        if !hover.is_empty() {
            delay = delay.max(Duration::from_millis(hover.len() as u64 * interval + 700));
        }
        let ui = flyout.as_weak();
        Timer::single_shot(delay, move || {
            let Some(flyout) = ui.upgrade() else { return };
            if let (Some(row), Some(n)) = (
                expand,
                std::env::var("DIMLY_INPUT")
                    .ok()
                    .and_then(|n| n.parse().ok()),
            ) {
                crate::select_input(row, n);
            }
            let size = flyout.window().size();
            let at = flyout.window().position();
            log(&format!(
                "flyout {}x{} at {},{}",
                size.width, size.height, at.x, at.y
            ));
            if let Ok(path) = std::env::var("DIMLY_SNAPSHOT")
                && let Ok(image) = flyout.window().take_snapshot()
            {
                let _ = save_bmp(&path, &image);
            }
            if cycles() > 0 {
                Timer::single_shot(CYCLE_OPEN, flyout::close);
            }
        });
    });
}

/// `pixels` are the icon bitmap's BGRA words.
#[cfg(windows)]
pub fn icon(size: i32, pixels: &[u32]) {
    let Ok(path) = std::env::var("DIMLY_ICON_SNAPSHOT") else {
        return;
    };
    let mut image = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(size as u32, size as u32);
    for (out, p) in image.make_mut_slice().iter_mut().zip(pixels) {
        let [b, g, r, a] = p.to_le_bytes();
        *out = slint::Rgba8Pixel { r, g, b, a };
    }
    let _ = save_bmp(&path, &image);
}

pub fn save_bmp(
    path: &str,
    image: &slint::SharedPixelBuffer<slint::Rgba8Pixel>,
) -> std::io::Result<()> {
    let (w, h) = (image.width(), image.height());
    let size = 54 + w * h * 4;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(b"BM");
    for v in [size, 0, 54, 40, w, (h as i32).wrapping_neg() as u32] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for p in image.as_slice() {
        out.extend_from_slice(&[p.b, p.g, p.r, p.a]);
    }
    std::fs::write(path, out)
}
