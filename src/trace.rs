//! Measurement hooks, only built with `--features trace`. Output goes to %TEMP%\\dimly-trace.log.
//! DIMLY_CYCLES=N opens and closes the flyout N times after startup.
//! DIMLY_SNAPSHOT=<file.bmp> saves the first flyout frame, rendered off-screen.
//! DIMLY_SETTINGS_SNAPSHOT=<file.bmp> opens the settings window at startup and saves its first frame.
//! DIMLY_SET=<value> sets the first flyout row at startup.
//! DIMLY_ICON_SNAPSHOT=<file.bmp> saves the drawn tray icon, with its alpha channel.
//! DIMLY_SCROLL=<notches> steps every row by that many wheel notches once the first values are read.
//! DIMLY_OSD_SNAPSHOT=<file.bmp> saves the first OSD frame.
use crate::display::{Brightness, Display};
use crate::flyout;
use crate::ui::{Flyout, Osd};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Timer, Weak};
use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

const CYCLE_INTERVAL: Duration = Duration::from_millis(1000);
const CYCLE_OPEN: Duration = Duration::from_millis(300);

/// The fake monitors' brightness, kept across enumerations like a real monitor's.
static FAKE_VALUES: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// DIMLY_FAKE_DISPLAYS=N replaces the real displays with N in-memory ones, so tests never touch
/// the user's monitors. DIMLY_FAKE_LATENCY_MS delays every call. DIMLY_FAKE_HANG=i makes every call
/// to display i after its first stall for DIMLY_FAKE_HANG_MS, or never return.
/// Every set is logged as "fake <i> set <value>".
pub fn fake_displays() -> Option<Vec<Display>> {
    let n: usize = std::env::var("DIMLY_FAKE_DISPLAYS").ok()?.parse().ok()?;
    let var = |name| std::env::var(name).ok().and_then(|v| v.parse().ok());
    let latency = Duration::from_millis(var("DIMLY_FAKE_LATENCY_MS").unwrap_or(0));
    let hang = var("DIMLY_FAKE_HANG").map(|i| i as usize);
    let hang_for = var("DIMLY_FAKE_HANG_MS").map(Duration::from_millis);
    FAKE_VALUES.lock().unwrap().resize(n, 50);
    Some(
        (0..n)
            .map(|i| Display {
                id: format!("fake#{i}"),
                name: format!("Fake display {}", i + 1),
                backend: Box::new(Fake {
                    index: i,
                    latency,
                    hang: hang == Some(i),
                    hang_for,
                    answered: false,
                }),
            })
            .collect(),
    )
}

struct Fake {
    index: usize,
    latency: Duration,
    hang: bool,
    hang_for: Option<Duration>,
    answered: bool,
}

impl Fake {
    fn wait(&mut self) {
        std::thread::sleep(self.latency);
        if self.hang && std::mem::replace(&mut self.answered, true) {
            match self.hang_for {
                Some(d) => std::thread::sleep(d),
                None => loop {
                    std::thread::park();
                },
            }
        }
    }
}

impl Brightness for Fake {
    fn get(&mut self) -> windows::core::Result<u32> {
        self.wait();
        Ok(FAKE_VALUES.lock().unwrap()[self.index])
    }

    fn set(&mut self, percent: u32) -> windows::core::Result<()> {
        self.wait();
        FAKE_VALUES.lock().unwrap()[self.index] = percent;
        log(&format!("fake {} set {percent}", self.index));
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

pub fn cycle_interval() -> Duration {
    CYCLE_INTERVAL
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
        if let Ok(path) = std::env::var("DIMLY_SNAPSHOT")
            && let Ok(image) = flyout.window().take_snapshot()
        {
            let _ = save_bmp(&path, &image);
        }
        if cycles() > 0 {
            Timer::single_shot(CYCLE_OPEN, flyout::close);
        }
    });
}

/// `pixels` are the icon bitmap's BGRA words.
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
