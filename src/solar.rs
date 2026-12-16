//! Rounded GeoNames city positions (CC BY 4.0).
//! Solar estimates follow https://gml.noaa.gov/grad/solcalc/solareqns.PDF.
use crate::config::{SUNRISE, SUNSET};
use crate::schedule::{DAY, MINUTE, now, wall_time};
use crate::{ui::SettingsWindow, with_app};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx};

const CITIES: &str = include_str!("cities.tsv");

#[derive(Clone, Copy)]
pub struct City {
    pub id: &'static str,
    name: &'static str,
    lat: f64,
    lon: f64,
}

fn parse(line: &'static str) -> Option<City> {
    let mut fields = line.split('\t');
    Some(City {
        id: fields.next()?,
        name: fields.next()?,
        lat: fields.nth(1)?.parse().ok()?,
        lon: fields.next()?.parse().ok()?,
    })
}

pub fn find(id: &str) -> Option<City> {
    CITIES
        .lines()
        .find(|line| line.split('\t').next() == Some(id))
        .and_then(parse)
}

fn search(text: &str) -> Vec<SharedString> {
    let prefix = text.trim().to_lowercase();
    if prefix.is_empty() {
        return Vec::new();
    }
    CITIES
        .lines()
        .filter(|line| {
            line.split('\t')
                .skip(1)
                .take(2)
                .any(|s| s.to_lowercase().starts_with(&prefix))
        })
        .filter_map(parse)
        .take(5)
        .map(|c| c.name.into())
        .collect()
}

fn summary(c: City) -> SharedString {
    let day = now().div_euclid(DAY);
    let time = |slot| {
        (day - 1..=day + 1)
            .filter_map(|d| c.local_time(d, slot))
            .find(|t| t.div_euclid(DAY) == day)
            .map_or_else(
                || "—".to_owned(),
                |t| format!("{:02}:{:02}", t / MINUTE / 60 % 24, t / MINUTE % 60),
            )
    };
    format!("{} · ↑ {}  ↓ {}", c.name, time(SUNRISE), time(SUNSET)).into()
}

pub fn bind(ui: &SettingsWindow) {
    with_app(|a| ui.set_city(a.config.city.map(summary).unwrap_or_default()));
    let weak = ui.as_weak();
    ui.on_search_city(move |text| {
        if let Some(ui) = weak.upgrade() {
            ui.set_matches(ModelRc::new(VecModel::from(search(&text))));
        }
    });
    let weak = ui.as_weak();
    ui.on_choose_city(move |name| {
        let city = CITIES
            .lines()
            .find(|line| line.split('\t').nth(1) == Some(name.as_str()))
            .and_then(parse);
        if let Some(ui) = weak.upgrade() {
            ui.set_city(city.map(summary).unwrap_or_default());
            ui.set_matches(Default::default());
        }
        with_app(|a| {
            a.config.city = city;
            a.config.save();
            a.schedule_changed();
        });
    });
}

fn date(ms: i64) -> Option<SYSTEMTIME> {
    let ticks = ms.checked_mul(10_000)?;
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    unsafe { FileTimeToSystemTime(&file, &mut utc).ok()? };
    Some(utc)
}

impl City {
    fn utc_minutes(self, day: i64, sunset: bool) -> Option<i64> {
        let t = date(day * DAY)?;
        let year = t.wYear;
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let start = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334][t.wMonth as usize - 1];
        let index = start + t.wDay - 1 + u16::from(leap && t.wMonth > 2);
        let g = std::f64::consts::TAU * f64::from(index) / if leap { 366. } else { 365. };
        let (s, c) = g.sin_cos();
        let (s2, c2) = (2. * g).sin_cos();
        let (s3, c3) = (3. * g).sin_cos();
        let eq = 229.18 * (0.000075 + 0.001868 * c - 0.032077 * s - 0.014615 * c2 - 0.040849 * s2);
        let dec = 0.006918 - 0.399912 * c + 0.070257 * s - 0.006758 * c2 + 0.000907 * s2
            - 0.002697 * c3
            + 0.00148 * s3;
        let lat = self.lat.to_radians();
        let angle = (90.833_f64.to_radians().cos() / (lat.cos() * dec.cos())
            - lat.tan() * dec.tan())
        .acos()
        .to_degrees();
        if !angle.is_finite() {
            return None;
        } // Polar day or night.
        Some((720. - 4. * (self.lon + if sunset { -angle } else { angle }) - eq).round() as i64)
    }

    pub fn local_time(self, day: i64, slot: u32) -> Option<i64> {
        let utc = date(day * DAY + self.utc_minutes(day, slot == SUNSET)? * MINUTE)?;
        let mut local = SYSTEMTIME::default();
        unsafe {
            SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local).ok()?;
        }
        Some(wall_time(local))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn solstices() {
        let berlin = find("2950159").unwrap();
        let day = |month| {
            wall_time(SYSTEMTIME {
                wYear: 2026,
                wMonth: month,
                wDay: 21,
                ..Default::default()
            }) / DAY
        };
        assert!((155..=170).contains(&berlin.utc_minutes(day(6), false).unwrap()));
        assert!((1170..=1190).contains(&berlin.utc_minutes(day(6), true).unwrap()));
        assert!((425..=445).contains(&berlin.utc_minutes(day(12), false).unwrap()));
        assert_eq!(City { lat: 80., ..berlin }.utc_minutes(day(6), true), None);
        assert_eq!(search("berlin")[0], "Berlin, DE");
    }
}
