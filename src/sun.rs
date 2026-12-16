use std::f32::consts::FRAC_PI_4;

/// The colour of the app logo, as opposed to the tray icon, which follows the taskbar theme.
pub const LOGO: u32 = 0xF5A524;

/// BGRA pixels of an outlined sun with eight rays, `size` square, in the colour `rgb` (0xRRGGBB).
/// The sun is `span` units across: 16 crops the ray tips to the edge, 17 leaves them round.
/// Also included by build.rs to draw the exe icon.
pub fn sun(size: i32, span: f32, rgb: u32) -> Vec<u32> {
    let unit = size as f32 / span;
    let stroke = (2.0 * unit).round().max(1.0);
    // Odd strokes are centred on a pixel to stay crisp.
    let center = size as f32 / 2.0 - if stroke % 2.0 == 1.0 { 0.5 } else { 0.0 };
    let radius = 4.5 * unit;
    let half = stroke / 2.0;
    // The ends of a ray's centre line; they cross when the stroke is longer than the ray.
    let (a, b) = (6.5 * unit + half, 7.2 * unit - half);
    let inside = |x: f32, y: f32| {
        let (dx, dy) = (x - center, y - center);
        let d = dx.hypot(dy);
        (d <= radius && d >= radius - stroke)
            || (0..8).any(|k| {
                let (uy, ux) = (k as f32 * FRAC_PI_4).sin_cos();
                let t = (dx * ux + dy * uy).clamp(a.min(b), a.max(b));
                (dx - ux * t).hypot(dy - uy * t) <= half
            })
    };
    let sample = |i: i32| (i as f32 + 0.5) / 8.0;
    (0..size * size)
        .map(|p| {
            let (x, y) = ((p % size) as f32, (p / size) as f32);
            let hits = (0..64)
                .filter(|&s| inside(x + sample(s % 8), y + sample(s / 8)))
                .count() as u32;
            ((hits * 255 + 32) / 64) << 24 | rgb
        })
        .collect()
}
