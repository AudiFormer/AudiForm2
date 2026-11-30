// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Where the sun is, for the live themes: its height above the horizon
//! for a place on Earth at a moment, from the standard solar position
//! equations (NOAA's, after Meeus' *Astronomical Algorithms*), good to
//! well under a degree. Dawn and dusk then come at the right time for the
//! place and the date: short twilights near the equator, long summer
//! evenings far north, the midnight sun and the polar night.
//!
//! The place is the user's (Settings > Appearance), or else the time
//! zone's: on Linux and macOS the zone's own coordinates from the system's
//! `zone1970.tab`; on Windows a main city of the Windows zone. Nothing
//! leaves the computer.

use std::f64::consts::PI;
use std::time::{SystemTime, UNIX_EPOCH};

fn rad(d: f64) -> f64 {
    d * PI / 180.0
}

fn deg(r: f64) -> f64 {
    r * 180.0 / PI
}

/// The sun's height above the horizon, in degrees (negative below it), at
/// `lat`, `lon` (degrees, east positive) and `unix` seconds (UTC), as it
/// is seen: lifted a little near the horizon by the air.
pub fn elevation(lat: f64, lon: f64, unix: f64) -> f64 {
    let jd = unix / 86_400.0 + 2_440_587.5;
    let t = (jd - 2_451_545.0) / 36_525.0;
    let l0 = (280.466_46 + t * (36_000.769_83 + t * 0.000_303_2)).rem_euclid(360.0);
    let m = 357.529_11 + t * (35_999.050_29 - 0.000_153_7 * t);
    let e = 0.016_708_634 - t * (0.000_042_037 + 0.000_000_126_7 * t);
    let c = rad(m).sin() * (1.914_602 - t * (0.004_817 + 0.000_014 * t))
        + rad(2.0 * m).sin() * (0.019_993 - 0.000_101 * t)
        + rad(3.0 * m).sin() * 0.000_289;
    let omega = 125.04 - 1934.136 * t;
    let lambda = l0 + c - 0.005_69 - 0.004_78 * rad(omega).sin();
    let eps0 =
        23.0 + (26.0 + (21.448 - t * (46.815 + t * (0.000_59 - t * 0.001_813))) / 60.0) / 60.0;
    let eps = eps0 + 0.002_56 * rad(omega).cos();
    let decl = (rad(eps).sin() * rad(lambda).sin()).asin();
    // The equation of time, minutes.
    let y = (rad(eps) / 2.0).tan().powi(2);
    let eot = 4.0
        * deg(y * (2.0 * rad(l0)).sin() - 2.0 * e * rad(m).sin()
            + 4.0 * e * y * rad(m).sin() * (2.0 * rad(l0)).cos()
            - 0.5 * y * y * (4.0 * rad(l0)).sin()
            - 1.25 * e * e * (2.0 * rad(m)).sin());
    let utc_min = (unix / 60.0).rem_euclid(1440.0);
    let solar = (utc_min + eot + 4.0 * lon).rem_euclid(1440.0);
    let hour = rad(solar / 4.0 - 180.0);
    let la = rad(lat);
    let cos_z = (la.sin() * decl.sin() + la.cos() * decl.cos() * hour.cos()).clamp(-1.0, 1.0);
    let h = 90.0 - deg(cos_z.acos());
    h + refraction(h)
}

/// How much the air lifts the sun near the horizon, degrees (Sæmundsson).
fn refraction(h: f64) -> f64 {
    if h < -2.0 {
        return 0.0;
    }
    let h = h.max(-1.9);
    1.02 / rad(h + 10.3 / (h + 5.11)).tan() / 60.0
}

pub fn now_unix() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// How far into night it is (0 = day, 1 = night) with the sun at `h`
/// degrees: day while it is more than 6 degrees up (golden hour, which
/// the live themes tint rather than darken), night once it is 11 below
/// (well into nautical twilight), smoothly between. The sky's colours
/// run wider still, 15 up to 12 below (`mall_life::sky_tint`).
pub fn night_mix(h: f64) -> f32 {
    let t = ((6.0 - h) / 17.0).clamp(0.0, 1.0);
    (t * t * (3.0 - 2.0 * t)) as f32
}

/// The local clock's distance from UTC now, in minutes.
pub fn utc_offset_minutes(local_minutes: f64, unix: f64) -> f64 {
    let utc = (unix / 60.0).rem_euclid(1440.0);
    let mut d = local_minutes - utc;
    if d > 720.0 {
        d -= 1440.0;
    }
    if d < -720.0 {
        d += 1440.0;
    }
    // Zones are whole quarter hours.
    (d / 15.0).round() * 15.0
}

/// Today's sunrise and sunset, local minutes past midnight (None on a day
/// with no sunrise or no sunset: the polar night, the midnight sun).
pub fn rise_and_set(lat: f64, lon: f64, unix: f64, offset_min: f64) -> (Option<f64>, Option<f64>) {
    let local_now = (unix / 60.0 + offset_min).rem_euclid(1440.0);
    let midnight = unix - local_now * 60.0;
    let at = |m: f64| elevation(lat, lon, midnight + m * 60.0);
    let (mut rise, mut set) = (None, None);
    let mut prev = at(0.0);
    let mut m = 1.0;
    while m <= 1440.0 {
        let h = at(m);
        if prev < -0.833 && h >= -0.833 && rise.is_none() {
            rise = Some(m);
        }
        if prev >= -0.833 && h < -0.833 && set.is_none() {
            set = Some(m);
        }
        prev = h;
        m += 1.0;
    }
    (rise, set)
}

pub fn clock_text(m: f64) -> String {
    let m = m.round() as i64;
    format!("{}:{:02}", m / 60 % 24, m % 60)
}

// ------------------------------------------------------------ the place

/// Where to work the sun out for: the user's coordinates, else the time
/// zone's, else a guess from the clock's offset from UTC (its longitude;
/// a middle latitude). With a few words on where that is.
pub fn place(user: Option<[f64; 2]>, offset_min: f64) -> (f64, f64, String) {
    if let Some([lat, lon]) = user {
        return (lat, lon, "your coordinates".into());
    }
    static ZONE: std::sync::OnceLock<Option<(f64, f64, String)>> = std::sync::OnceLock::new();
    if let Some((lat, lon, city)) = ZONE.get_or_init(zone_place).clone() {
        return (lat, lon, format!("your time zone ({city})"));
    }
    (
        40.0,
        offset_min / 4.0,
        "your clock's time zone (roughly)".into(),
    )
}

/// The moment to show the live themes for: now, or today at local
/// `AF2_LIVE_MINUTES` (for screenshots).
pub fn moment(local_minutes_now: f64) -> f64 {
    let now = now_unix();
    match std::env::var("AF2_LIVE_MINUTES")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
    {
        Some(m) => now - local_minutes_now * 60.0 + m * 60.0,
        None => now,
    }
}

/// Where the time zone is, and its name, or None.
pub fn zone_place() -> Option<(f64, f64, String)> {
    zone_place_os()
}

#[cfg(windows)]
fn zone_place_os() -> Option<(f64, f64, String)> {
    #[repr(C)]
    struct SystemTime16([u16; 8]);
    #[repr(C)]
    struct Dynamic {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: SystemTime16,
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: SystemTime16,
        daylight_bias: i32,
        key_name: [u16; 128],
        dynamic_disabled: u8,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDynamicTimeZoneInformation(t: *mut Dynamic) -> u32;
    }
    // SAFETY: the struct is laid out as DYNAMIC_TIME_ZONE_INFORMATION and
    // the call only fills it in.
    let key = unsafe {
        let mut t: Dynamic = std::mem::zeroed();
        if GetDynamicTimeZoneInformation(&mut t) == u32::MAX {
            return None;
        }
        let n = t.key_name.iter().position(|&c| c == 0).unwrap_or(128);
        String::from_utf16_lossy(&t.key_name[..n])
    };
    windows_zone(&key).map(|(lat, lon, city)| (lat, lon, city.to_string()))
}

#[cfg(unix)]
fn zone_place_os() -> Option<(f64, f64, String)> {
    let name = std::env::var("TZ")
        .ok()
        .map(|t| t.trim_start_matches(':').to_string())
        .filter(|t| t.contains('/'))
        .or_else(|| {
            let link = std::fs::read_link("/etc/localtime").ok()?;
            let s = link.to_string_lossy().to_string();
            let i = s.find("zoneinfo/")?;
            Some(s[i + 9..].to_string())
        })
        .or_else(|| {
            std::fs::read_to_string("/etc/timezone")
                .ok()
                .map(|s| s.trim().to_string())
        })?;
    for tab in [
        "/usr/share/zoneinfo/zone1970.tab",
        "/usr/share/zoneinfo/zone.tab",
    ] {
        if let Ok(text) = std::fs::read_to_string(tab) {
            if let Some((lat, lon)) = zone_tab(&text, &name) {
                let city = name.rsplit('/').next().unwrap_or(&name).replace('_', " ");
                return Some((lat, lon, city));
            }
        }
    }
    None
}

#[cfg(not(any(windows, unix)))]
fn zone_place_os() -> Option<(f64, f64, String)> {
    None
}

/// A zone's coordinates from a `zone.tab`-style table (`±DDMM±DDDMM` or
/// `±DDMMSS±DDDMMSS`).
#[cfg_attr(not(unix), allow(dead_code))]
pub fn zone_tab(text: &str, zone: &str) -> Option<(f64, f64)> {
    for line in text.lines() {
        if line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 3 || cols[2] != zone {
            continue;
        }
        let c = cols[1];
        let split = c[1..].find(['+', '-'])? + 1;
        let part = |s: &str| -> Option<f64> {
            let sign = if s.starts_with('-') { -1.0 } else { 1.0 };
            let d = &s[1..];
            let (dd, rest) = d.split_at(if d.len() % 2 == 0 { 2 } else { 3 });
            let mm = rest
                .get(0..2)
                .and_then(|x| x.parse::<f64>().ok())
                .unwrap_or(0.0);
            let ss = rest
                .get(2..4)
                .and_then(|x| x.parse::<f64>().ok())
                .unwrap_or(0.0);
            Some(sign * (dd.parse::<f64>().ok()? + mm / 60.0 + ss / 3600.0))
        };
        return Some((part(&c[..split])?, part(&c[split..])?));
    }
    None
}

/// A main city for each Windows time zone: (latitude, longitude, city).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn windows_zone(key: &str) -> Option<(f64, f64, &'static str)> {
    Some(match key {
        "Dateline Standard Time" => (-0.5, -176.5, "Baker Island"),
        "UTC-11" => (-14.3, -170.7, "Pago Pago"),
        "Aleutian Standard Time" => (51.9, -176.6, "Adak"),
        "Hawaiian Standard Time" => (21.3, -157.9, "Honolulu"),
        "Marquesas Standard Time" => (-9.0, -139.5, "Marquesas"),
        "Alaskan Standard Time" => (61.2, -149.9, "Anchorage"),
        "UTC-09" => (-23.1, -135.0, "Gambier"),
        "Pacific Standard Time (Mexico)" => (32.5, -117.0, "Tijuana"),
        "UTC-08" => (-25.1, -130.1, "Pitcairn"),
        "Pacific Standard Time" => (34.05, -118.24, "Los Angeles"),
        "US Mountain Standard Time" => (33.45, -112.07, "Phoenix"),
        "Mountain Standard Time (Mexico)" => (23.2, -106.4, "Mazatlán"),
        "Mountain Standard Time" => (39.74, -104.99, "Denver"),
        "Yukon Standard Time" => (60.7, -135.1, "Whitehorse"),
        "Central America Standard Time" => (14.6, -90.5, "Guatemala City"),
        "Central Standard Time" => (41.88, -87.63, "Chicago"),
        "Easter Island Standard Time" => (-27.1, -109.4, "Easter Island"),
        "Central Standard Time (Mexico)" => (19.43, -99.13, "Mexico City"),
        "Canada Central Standard Time" => (50.45, -104.6, "Regina"),
        "SA Pacific Standard Time" => (4.71, -74.07, "Bogotá"),
        "Eastern Standard Time (Mexico)" => (21.16, -86.85, "Cancún"),
        "Eastern Standard Time" => (40.71, -74.01, "New York"),
        "Haiti Standard Time" => (18.54, -72.34, "Port-au-Prince"),
        "Cuba Standard Time" => (23.11, -82.37, "Havana"),
        "US Eastern Standard Time" => (39.77, -86.16, "Indianapolis"),
        "Turks And Caicos Standard Time" => (21.46, -71.14, "Grand Turk"),
        "Paraguay Standard Time" => (-25.26, -57.58, "Asunción"),
        "Atlantic Standard Time" => (44.65, -63.57, "Halifax"),
        "Venezuela Standard Time" => (10.48, -66.9, "Caracas"),
        "Central Brazilian Standard Time" => (-15.6, -56.1, "Cuiabá"),
        "SA Western Standard Time" => (10.65, -61.5, "Port of Spain"),
        "Pacific SA Standard Time" => (-33.45, -70.67, "Santiago"),
        "Newfoundland Standard Time" => (47.56, -52.71, "St. John's"),
        "Tocantins Standard Time" => (-10.2, -48.3, "Palmas"),
        "E. South America Standard Time" => (-23.55, -46.63, "São Paulo"),
        "SA Eastern Standard Time" => (4.94, -52.33, "Cayenne"),
        "Argentina Standard Time" => (-34.6, -58.38, "Buenos Aires"),
        "Greenland Standard Time" => (64.18, -51.72, "Nuuk"),
        "Montevideo Standard Time" => (-34.9, -56.16, "Montevideo"),
        "Magallanes Standard Time" => (-53.16, -70.91, "Punta Arenas"),
        "Saint Pierre Standard Time" => (46.78, -56.18, "Saint-Pierre"),
        "Bahia Standard Time" => (-12.97, -38.5, "Salvador"),
        "UTC-02" => (-3.85, -32.42, "Fernando de Noronha"),
        "Azores Standard Time" => (37.74, -25.67, "Ponta Delgada"),
        "Cape Verde Standard Time" => (14.93, -23.51, "Praia"),
        "UTC" => (51.48, 0.0, "Greenwich"),
        "GMT Standard Time" => (51.51, -0.13, "London"),
        "Greenwich Standard Time" => (64.15, -21.94, "Reykjavík"),
        "Sao Tome Standard Time" => (0.34, 6.73, "São Tomé"),
        "Morocco Standard Time" => (33.57, -7.59, "Casablanca"),
        "W. Europe Standard Time" => (52.52, 13.4, "Berlin"),
        "Central Europe Standard Time" => (47.5, 19.04, "Budapest"),
        "Romance Standard Time" => (48.86, 2.35, "Paris"),
        "Central European Standard Time" => (52.23, 21.01, "Warsaw"),
        "W. Central Africa Standard Time" => (6.52, 3.38, "Lagos"),
        "Jordan Standard Time" => (31.95, 35.93, "Amman"),
        "GTB Standard Time" => (37.98, 23.73, "Athens"),
        "Middle East Standard Time" => (33.89, 35.5, "Beirut"),
        "Egypt Standard Time" => (30.04, 31.24, "Cairo"),
        "E. Europe Standard Time" => (47.01, 28.86, "Chișinău"),
        "Syria Standard Time" => (33.51, 36.29, "Damascus"),
        "West Bank Standard Time" => (31.9, 35.2, "Ramallah"),
        "South Africa Standard Time" => (-26.2, 28.05, "Johannesburg"),
        "FLE Standard Time" => (50.45, 30.52, "Kyiv"),
        "Israel Standard Time" => (31.77, 35.21, "Jerusalem"),
        "South Sudan Standard Time" => (4.85, 31.58, "Juba"),
        "Kaliningrad Standard Time" => (54.71, 20.51, "Kaliningrad"),
        "Sudan Standard Time" => (15.5, 32.56, "Khartoum"),
        "Libya Standard Time" => (32.89, 13.19, "Tripoli"),
        "Namibia Standard Time" => (-22.56, 17.08, "Windhoek"),
        "Arabic Standard Time" => (33.31, 44.36, "Baghdad"),
        "Turkey Standard Time" => (41.01, 28.98, "Istanbul"),
        "Arab Standard Time" => (24.71, 46.68, "Riyadh"),
        "Belarus Standard Time" => (53.9, 27.56, "Minsk"),
        "Russian Standard Time" => (55.76, 37.62, "Moscow"),
        "E. Africa Standard Time" => (-1.29, 36.82, "Nairobi"),
        "Volgograd Standard Time" => (48.71, 44.51, "Volgograd"),
        "Iran Standard Time" => (35.69, 51.39, "Tehran"),
        "Arabian Standard Time" => (25.2, 55.27, "Dubai"),
        "Astrakhan Standard Time" => (46.35, 48.04, "Astrakhan"),
        "Azerbaijan Standard Time" => (40.41, 49.87, "Baku"),
        "Russia Time Zone 3" => (53.2, 50.15, "Samara"),
        "Mauritius Standard Time" => (-20.16, 57.5, "Port Louis"),
        "Saratov Standard Time" => (51.53, 46.03, "Saratov"),
        "Georgian Standard Time" => (41.72, 44.79, "Tbilisi"),
        "Caucasus Standard Time" => (40.18, 44.51, "Yerevan"),
        "Afghanistan Standard Time" => (34.53, 69.17, "Kabul"),
        "West Asia Standard Time" => (41.3, 69.24, "Tashkent"),
        "Qyzylorda Standard Time" => (44.85, 65.51, "Qyzylorda"),
        "Ekaterinburg Standard Time" => (56.84, 60.61, "Yekaterinburg"),
        "Pakistan Standard Time" => (24.86, 67.0, "Karachi"),
        "India Standard Time" => (28.61, 77.21, "New Delhi"),
        "Sri Lanka Standard Time" => (6.93, 79.86, "Colombo"),
        "Nepal Standard Time" => (27.72, 85.32, "Kathmandu"),
        "Central Asia Standard Time" => (43.24, 76.89, "Almaty"),
        "Bangladesh Standard Time" => (23.81, 90.41, "Dhaka"),
        "Omsk Standard Time" => (54.99, 73.37, "Omsk"),
        "Myanmar Standard Time" => (16.87, 96.2, "Yangon"),
        "SE Asia Standard Time" => (13.76, 100.5, "Bangkok"),
        "Altai Standard Time" => (53.35, 83.78, "Barnaul"),
        "W. Mongolia Standard Time" => (48.0, 91.64, "Hovd"),
        "North Asia Standard Time" => (56.01, 92.85, "Krasnoyarsk"),
        "N. Central Asia Standard Time" => (55.03, 82.92, "Novosibirsk"),
        "Tomsk Standard Time" => (56.48, 84.95, "Tomsk"),
        "China Standard Time" => (31.23, 121.47, "Shanghai"),
        "North Asia East Standard Time" => (52.29, 104.3, "Irkutsk"),
        "Singapore Standard Time" => (1.35, 103.82, "Singapore"),
        "W. Australia Standard Time" => (-31.95, 115.86, "Perth"),
        "Taipei Standard Time" => (25.03, 121.57, "Taipei"),
        "Ulaanbaatar Standard Time" => (47.89, 106.91, "Ulaanbaatar"),
        "Aus Central W. Standard Time" => (-31.72, 128.88, "Eucla"),
        "Transbaikal Standard Time" => (52.03, 113.5, "Chita"),
        "Tokyo Standard Time" => (35.68, 139.69, "Tokyo"),
        "North Korea Standard Time" => (39.04, 125.76, "Pyongyang"),
        "Korea Standard Time" => (37.57, 126.98, "Seoul"),
        "Yakutsk Standard Time" => (62.03, 129.73, "Yakutsk"),
        "Cen. Australia Standard Time" => (-34.93, 138.6, "Adelaide"),
        "AUS Central Standard Time" => (-12.46, 130.84, "Darwin"),
        "E. Australia Standard Time" => (-27.47, 153.03, "Brisbane"),
        "AUS Eastern Standard Time" => (-33.87, 151.21, "Sydney"),
        "West Pacific Standard Time" => (13.44, 144.79, "Guam"),
        "Tasmania Standard Time" => (-42.88, 147.33, "Hobart"),
        "Vladivostok Standard Time" => (43.12, 131.89, "Vladivostok"),
        "Lord Howe Standard Time" => (-31.55, 159.08, "Lord Howe Island"),
        "Bougainville Standard Time" => (-6.23, 155.57, "Bougainville"),
        "Russia Time Zone 10" => (67.55, 153.71, "Srednekolymsk"),
        "Magadan Standard Time" => (59.56, 150.81, "Magadan"),
        "Norfolk Standard Time" => (-29.06, 167.96, "Norfolk Island"),
        "Sakhalin Standard Time" => (46.96, 142.73, "Yuzhno-Sakhalinsk"),
        "Central Pacific Standard Time" => (-9.43, 159.95, "Honiara"),
        "Russia Time Zone 11" => (53.02, 158.65, "Petropavlovsk-Kamchatsky"),
        "New Zealand Standard Time" => (-36.85, 174.76, "Auckland"),
        "UTC+12" => (1.33, 172.98, "Tarawa"),
        "Fiji Standard Time" => (-18.14, 178.44, "Suva"),
        "Chatham Islands Standard Time" => (-43.95, -176.55, "Chatham Islands"),
        "UTC+13" => (-3.37, -171.73, "Kanton"),
        "Tonga Standard Time" => (-21.14, -175.2, "Nukuʻalofa"),
        "Samoa Standard Time" => (-13.83, -171.76, "Apia"),
        "Line Islands Standard Time" => (1.87, -157.43, "Kiritimati"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-06-21 and 2026-12-21, 00:00 UTC.
    const JUNE: f64 = 1_782_000_000.0;
    const DEC: f64 = 1_797_811_200.0;

    #[test]
    fn noon_sun_is_high_in_summer_and_low_in_winter() {
        // Denver: the highest the sun gets on each day.
        let (lat, lon) = (39.74, -104.99);
        let peak = |day: f64| {
            (0..1440)
                .map(|m| elevation(lat, lon, day + m as f64 * 60.0))
                .fold(-90.0, f64::max)
        };
        let summer = peak(JUNE);
        let winter = peak(DEC);
        // 90 - lat ± 23.44.
        assert!((summer - 73.7).abs() < 1.0, "{summer}");
        assert!((winter - 26.8).abs() < 1.0, "{winter}");
    }

    #[test]
    fn denver_sunrise_and_sunset_in_december() {
        // Around 7:15 and 16:40 Mountain Standard Time.
        let (rise, set) = rise_and_set(39.74, -104.99, DEC + 18.0 * 3600.0, -420.0);
        let (rise, set) = (rise.unwrap(), set.unwrap());
        assert!(
            (rise - (7.0 * 60.0 + 17.0)).abs() < 12.0,
            "{}",
            clock_text(rise)
        );
        assert!(
            (set - (16.0 * 60.0 + 40.0)).abs() < 12.0,
            "{}",
            clock_text(set)
        );
    }

    #[test]
    fn the_far_north_has_its_midnight_sun_and_polar_night() {
        // Tromsø.
        let (lat, lon) = (69.65, 18.96);
        let june = rise_and_set(lat, lon, JUNE + 12.0 * 3600.0, 120.0);
        assert_eq!(june, (None, None));
        assert!(elevation(lat, lon, JUNE + 23.0 * 3600.0) > 0.0);
        assert!(elevation(lat, lon, DEC + 11.0 * 3600.0) < 0.0);
    }

    #[test]
    fn dusk_blends_from_six_degrees_up_to_eleven_below() {
        assert_eq!(night_mix(10.0), 0.0);
        assert_eq!(night_mix(6.0), 0.0);
        assert_eq!(night_mix(-11.0), 1.0);
        let mid = night_mix(-2.5);
        assert!(mid > 0.4 && mid < 0.6, "{mid}");
    }

    #[test]
    fn zone_tab_coordinates_are_read() {
        let tab = "# comment\nUS\t+394421-1045903\tAmerica/Denver\tMountain (most areas)\nAU\t-3352+15113\tAustralia/Sydney\tNew South Wales\n";
        let (lat, lon) = zone_tab(tab, "America/Denver").unwrap();
        assert!(
            (lat - 39.739).abs() < 0.01 && (lon + 104.984).abs() < 0.01,
            "{lat} {lon}"
        );
        let (lat, lon) = zone_tab(tab, "Australia/Sydney").unwrap();
        assert!(
            (lat + 33.867).abs() < 0.01 && (lon - 151.217).abs() < 0.01,
            "{lat} {lon}"
        );
        assert!(windows_zone("Mountain Standard Time").is_some());
    }

    #[test]
    fn the_offset_from_utc_is_found_in_quarter_hours() {
        // 12:00 UTC; local 05:00 is UTC-7, local 17:30 is UTC+5:30.
        let unix = 1_797_854_400.0;
        assert_eq!(utc_offset_minutes(300.0, unix), -420.0);
        assert_eq!(utc_offset_minutes(1050.0, unix), 330.0);
    }
}
