//! Rounded GeoNames city positions (CC BY 4.0).
//! Solar estimates follow https://gml.noaa.gov/grad/solcalc/solareqns.PDF.
use crate::config::{SUNRISE, SUNSET};
use crate::platform::time::to_local;
use crate::schedule::{DAY, MINUTE, now};
use crate::{ui::SettingsWindow, with_app};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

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
                // Some have two spellings without accents: Zurich;Zuerich.
                .flat_map(|s| s.split(';'))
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
            #[cfg(target_os = "linux")]
            a.update_night_light();
            a.schedule_changed();
        });
    });
}

/// The day of its year, from 0, and whether that is a leap year, of a day counted from 1970.
fn day_of_year(day: i64) -> (i64, bool) {
    let leap = |y: i64| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    // Leap days before a year, counted from year 1.
    let leaps = |y: i64| (y - 1).div_euclid(4) - (y - 1).div_euclid(100) + (y - 1).div_euclid(400);
    let start = |y: i64| 365 * (y - 1970) + leaps(y) - leaps(1970);
    let mut year = 1970 + day.div_euclid(365);
    while start(year) > day {
        year -= 1;
    }
    (day - start(year), leap(year))
}

impl City {
    fn utc_minutes(self, day: i64, sunset: bool) -> Option<i64> {
        let (index, leap) = day_of_year(day);
        let g = std::f64::consts::TAU * index as f64 / if leap { 366. } else { 365. };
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
        to_local(day * DAY + self.utc_minutes(day, slot == SUNSET)? * MINUTE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_of_years() {
        assert_eq!(day_of_year(0), (0, false));
        assert_eq!(day_of_year(-1), (364, false)); // 31 December 1969
        assert_eq!(day_of_year(20_625), (171, false)); // 21 June 2026
        assert_eq!(day_of_year(19_782), (59, true)); // 29 February 2024
        assert_eq!(day_of_year(20_088), (365, true)); // 31 December 2024
        assert_eq!(day_of_year(20_089), (0, false)); // 1 January 2025
        assert_eq!(day_of_year(11_016), (59, true)); // 29 February 2000
    }

    #[test]
    fn cities_are_found_without_their_accents() {
        for text in ["Zürich", "zurich", "zuerich"] {
            assert_eq!(search(text)[0], "Zürich, CH");
        }
        assert_eq!(search("dong hoi")[0], "Đồng Hới, VN");
    }

    #[test]
    fn solstices() {
        let berlin = find("2950159").unwrap();
        // 21 June and 21 December 2026.
        let day = |month| if month == 6 { 20_625 } else { 20_808 };
        assert!((155..=170).contains(&berlin.utc_minutes(day(6), false).unwrap()));
        assert!((1170..=1190).contains(&berlin.utc_minutes(day(6), true).unwrap()));
        assert!((425..=445).contains(&berlin.utc_minutes(day(12), false).unwrap()));
        assert_eq!(City { lat: 80., ..berlin }.utc_minutes(day(6), true), None);
        assert_eq!(search("berlin")[0], "Berlin, DE");
    }
}
