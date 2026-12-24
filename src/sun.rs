use std::f32::consts::FRAC_1_SQRT_2;

/// BGRA pixels of the logo and tray icon, `size` square: a star with a half-round opening.
/// Also included by build.rs to draw the exe icon.
pub fn sun(size: i32) -> Vec<u32> {
    // The star is 16 units across: two squares with rounded corners, one of them on its tip.
    const CORNER: f32 = 1.2;
    const OPENING: f32 = 4.4;
    let half = (8.0 - CORNER) * FRAC_1_SQRT_2;
    let square = |x: f32, y: f32| {
        let (x, y) = (x.abs() - half, y.abs() - half);
        x.max(y) <= CORNER && x.max(0.0).hypot(y.max(0.0)) <= CORNER
    };
    let inside = |x: f32, y: f32| {
        (x >= 0.0 || x.hypot(y) > OPENING)
            && (square(x, y) || square((x + y) * FRAC_1_SQRT_2, (x - y) * FRAC_1_SQRT_2))
    };
    let unit = |pixel: i32, sample: i32| {
        (pixel as f32 + (sample as f32 + 0.5) / 8.0) * 16.0 / size as f32 - 8.0
    };
    (0..size * size)
        .map(|p| {
            let hits = (0..64)
                .filter(|s| inside(unit(p % size, s % 8), unit(p / size, s / 8)))
                .count() as u32;
            ((hits * 255 + 32) / 64) << 24 | 0xF5A524
        })
        .collect()
}
