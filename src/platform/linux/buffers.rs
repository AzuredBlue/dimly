//! What Slint's windows are drawn into, in place of softbuffer's buffers. Those cannot be transparent,
//! as round corners need, and pass for intact after a resize, so each frame would have to be drawn
//! whole.
use super::window::{Shell, State};
use i_slint_core::partial_renderer::DirtyRegion;
use i_slint_core::window::WindowInner;
use i_slint_renderer_skia::SkiaRenderer;
use i_slint_renderer_skia::skia_safe::ColorType;
use i_slint_renderer_skia::software_surface::{RenderBuffer, SoftwareSurface};
use memmap2::MmapMut;
use slint::{PhysicalSize, PlatformError};
use std::cell::RefCell;
use std::fs::File;
use std::io::{self, Write};
use std::num::NonZeroU32;
use std::os::fd::{AsFd, FromRawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use wayland_client::protocol::wl_buffer::{self, WlBuffer};
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols_plasma::shadow::client::org_kde_kwin_shadow::OrgKdeKwinShadow;
use wayland_protocols_plasma::shadow::client::org_kde_kwin_shadow_manager::OrgKdeKwinShadowManager;

/// Of a popup, as on Windows, and of the settings window.
const RADIUS: f32 = 8.0;

/// A window's buffers: the one it shows, and mostly one more, which KWin is done with.
struct Buffers {
    shell: &'static Shell,
    surface: WlSurface,
    _shadow: Option<Shadow>,
    buffers: RefCell<Vec<Buffer>>,
}

struct Buffer {
    size: PhysicalSize,
    pixels: MmapMut,
    buffer: WlBuffer,
    /// KWin does not read it.
    free: Arc<AtomicBool>,
    /// How many frames ago it was drawn; 0 for never.
    age: u8,
}

/// Has Slint draw `window` into buffers of ours. Before its first frame.
pub fn install(shell: &'static Shell, window: &slint::Window, surface: WlSurface) {
    let adapter = WindowInner::from_pub(window).window_adapter();
    let renderer: *const _ = adapter.renderer();
    // SAFETY: ui.rs selects Slint's Skia renderer, which is what the window gives.
    let renderer = unsafe { &*renderer.cast::<SkiaRenderer>() };
    renderer.set_surface(Box::new(SoftwareSurface::from(Buffers {
        shell,
        _shadow: Shadow::new(shell, &surface),
        surface,
        buffers: RefCell::default(),
    })));
}

impl RenderBuffer for Buffers {
    fn with_buffer(
        &self,
        window: &slint::Window,
        size: PhysicalSize,
        render: &mut dyn FnMut(
            NonZeroU32,
            NonZeroU32,
            ColorType,
            u8,
            &mut [u8],
        ) -> Result<Option<DirtyRegion>, PlatformError>,
    ) -> Result<(), PlatformError> {
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return Ok(());
        };
        self.shell.dispatch();
        let mut buffers = self.buffers.borrow_mut();
        let free = |b: &Buffer| b.free.load(Ordering::Relaxed);
        buffers.retain(|b| b.size == size || !free(b));
        let ready = buffers.iter().position(|b| b.size == size && free(b));
        let ready = match ready {
            Some(i) => i,
            None => {
                let new = Buffer::new(self.shell, size)
                    .map_err(|e| format!("Error creating a window's buffer: {e}"))?;
                buffers.push(new);
                buffers.len() - 1
            }
        };
        let buffer = &mut buffers[ready];
        let changed = render(
            width,
            height,
            ColorType::BGRA8888,
            buffer.age,
            &mut buffer.pixels,
        )?;
        let scale = window.scale_factor();
        round_corners(&mut buffer.pixels, size, RADIUS * scale);
        buffer.free.store(false, Ordering::Relaxed);
        self.surface.attach(Some(&buffer.buffer), 0, 0);
        if let Some(changed) = changed {
            for part in changed.iter() {
                let (from, to) = (part.min * scale, part.max * scale);
                let (x, y) = (from.x.floor() as i32, from.y.floor() as i32);
                let (right, bottom) = (to.x.ceil() as i32, to.y.ceil() as i32);
                self.surface.damage_buffer(x, y, right - x, bottom - y);
            }
        } else {
            self.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        }
        self.surface.commit();
        self.shell.flush();
        for b in buffers.iter_mut().filter(|b| b.age > 0) {
            b.age = b.age.saturating_add(1);
        }
        buffers[ready].age = 1;
        Ok(())
    }
}

impl Buffer {
    fn new(shell: &Shell, size: PhysicalSize) -> io::Result<Self> {
        let (width, height) = (size.width as i32, size.height as i32);
        let (file, pool) = shared(shell, width * height * 4)?;
        // SAFETY: only KWin has the file too, and it only reads.
        let pixels = unsafe { MmapMut::map_mut(&file)? };
        let free = Arc::new(AtomicBool::new(true));
        let format = Format::Argb8888;
        let queue = shell.queue();
        let buffer = pool.create_buffer(0, width, height, width * 4, format, &queue, free.clone());
        pool.destroy();
        Ok(Self {
            size,
            pixels,
            buffer,
            free,
            age: 0,
        })
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

/// Memory shared with KWin.
fn shared(shell: &Shell, length: i32) -> io::Result<(File, WlShmPool)> {
    // SAFETY: the name is a string, and the descriptor is new.
    let file = unsafe {
        let fd = libc::memfd_create(c"dimly".as_ptr(), libc::MFD_CLOEXEC);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        File::from_raw_fd(fd)
    };
    file.set_len(length as u64)?;
    let pool = (shell.shm).create_pool(file.as_fd(), length, &shell.queue(), ());
    Ok((file, pool))
}

/// How much of a pixel is inside a corner whose circle has its centre `x`,`y` away.
fn cover(radius: f32, x: f32, y: f32) -> f32 {
    (radius - x.hypot(y) + 0.5).clamp(0.0, 1.0)
}

/// Makes the corners transparent where they were just drawn, as Skia leaves every pixel opaque.
fn round_corners(pixels: &mut [u8], size: PhysicalSize, radius: f32) {
    let (width, height) = (size.width as usize, size.height as usize);
    let side = (radius.ceil() as usize).min(width / 2).min(height / 2);
    for (x, y) in (0..side).flat_map(|y| (0..side).map(move |x| (x, y))) {
        let cover = cover(radius, radius - x as f32 - 0.5, radius - y as f32 - 0.5);
        let (right, bottom) = (width - 1 - x, height - 1 - y);
        for (x, y) in [(x, y), (right, y), (x, bottom), (right, bottom)] {
            let at = (y * width + x) * 4;
            let pixel = &mut pixels[at..at + 4];
            if pixel[3] == u8::MAX {
                for part in pixel {
                    *part = (f32::from(*part) * cover).round() as u8;
                }
            }
        }
    }
}

/// The shadow KWin draws around a window.
struct Shadow {
    shadow: OrgKdeKwinShadow,
    /// The four corners and the sides between them, which KWin stretches.
    parts: [WlBuffer; 8],
}

impl Shadow {
    /// How far it reaches, and how much further below than above.
    const REACH: i32 = 18;
    const DROP: i32 = 4;

    /// Before the window's first frame.
    fn new(shell: &Shell, surface: &WlSurface) -> Option<Self> {
        let manager = shell.shadows.as_ref()?;
        // One image of the shadow around a window of the least size, where the sides are 1 pixel long.
        let corner = Self::REACH + RADIUS as i32;
        let side = 2 * corner + 1;
        let pixels = (0..side).flat_map(|y| (0..side).map(move |x| (x, y)));
        let pixels: Vec<u8> = pixels
            .flat_map(|(x, y)| {
                // From the circle of the nearest corner.
                let away = |v: i32| ((v - corner).abs()) as f32;
                let outside = (away(x).hypot(away(y)) - RADIUS).max(0.0) / Self::REACH as f32;
                let alpha = 0.28 * (1.0 - outside).max(0.0).powi(2);
                [0, 0, 0, (alpha * 255.0).round() as u8]
            })
            .collect();
        // The parts at the right end in the row after their last one.
        let (mut file, pool) = shared(shell, side * (side + 1) * 4).ok()?;
        file.write_all(&pixels).ok()?;
        let queue = shell.queue();
        let part = |x: i32, y: i32, width: i32, height: i32| {
            let at = (y * side + x) * 4;
            let format = Format::Argb8888;
            pool.create_buffer(at, width, height, side * 4, format, &queue, Arc::default())
        };
        let end = corner + 1;
        let parts = [
            part(0, 0, corner, corner),
            part(corner, 0, 1, corner),
            part(end, 0, corner, corner),
            part(end, corner, corner, 1),
            part(end, end, corner, corner),
            part(corner, end, 1, corner),
            part(0, end, corner, corner),
            part(0, corner, corner, 1),
        ];
        pool.destroy();
        let shadow = manager.create(surface, &queue, ());
        shadow.attach_top_left(&parts[0]);
        shadow.attach_top(&parts[1]);
        shadow.attach_top_right(&parts[2]);
        shadow.attach_right(&parts[3]);
        shadow.attach_bottom_right(&parts[4]);
        shadow.attach_bottom(&parts[5]);
        shadow.attach_bottom_left(&parts[6]);
        shadow.attach_left(&parts[7]);
        let (reach, drop) = (f64::from(Self::REACH), f64::from(Self::DROP));
        shadow.set_left_offset(reach);
        shadow.set_top_offset(reach - drop);
        shadow.set_right_offset(reach);
        shadow.set_bottom_offset(reach + drop);
        shadow.commit();
        Some(Self { shadow, parts })
    }
}

impl Drop for Shadow {
    fn drop(&mut self) {
        self.shadow.destroy();
        self.parts.iter().for_each(WlBuffer::destroy);
    }
}

delegate_noop!(State: ignore WlShm);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: OrgKdeKwinShadowManager);
delegate_noop!(State: OrgKdeKwinShadow);

impl Dispatch<WlBuffer, Arc<AtomicBool>> for State {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        _: wl_buffer::Event,
        free: &Arc<AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Its only event: KWin released it.
        free.store(true, Ordering::Relaxed);
    }
}
