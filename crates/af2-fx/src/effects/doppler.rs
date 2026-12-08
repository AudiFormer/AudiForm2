// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Doppler Shifter: the sound as a source moving past the listener, on
//! a straight line (a car driving by) or round a circle (a bee round
//! your head, a spinning speaker). Its distance sets the delay the sound
//! takes to arrive (the pitch rises as it comes and falls as it goes),
//! and, each with its own switch, the level (nearer is louder), the pan
//! (where it is) and the air (far away is duller).
//!
//! The listener faces forward (+y) at the origin; x is to the right. The
//! delay is measured against the nearest the path comes, so the effect
//! reports only that much latency, not the whole time sound would take.

use std::f64::consts::PI;

use super::{choice, num, toggle, EffectInfo, Params, Processor};

use super::parts::flush;

pub const ID: &str = "af.doppler_shifter";

pub const PATHS: [&str; 2] = ["Straight Line", "Circle"];
const SPEED_OF_SOUND: f64 = 343.0;

/// The longest delay held (seconds): past it a far source stops slowing.
const MAX_DELAY_S: f64 = 6.0;

pub fn info() -> EffectInfo {
    EffectInfo {
        id: ID,
        name: "Doppler Shifter",
        category: "Special",
        description: "Moves the sound past you, on a straight line like a passing car or round a circle like a \
                      buzzing bee: its pitch rises as it comes and falls as it goes, and its level, pan and air \
                      follow where it is.",
        sidechain: false,
        params: vec![
            choice("path", "Path", &PATHS, 0),
            num("speed", "Speed", "km/h", 0.5, 1200.0, 80.0, 0.1).log(),
            num("distance", "Starting distance", "m", 1.0, 1000.0, 80.0, 0.1).log().group("Straight Line"),
            num("direction", "Direction", "°", -180.0, 180.0, 0.0, 1.0).group("Straight Line"),
            num("passes", "Passes in front by", "m", 0.5, 200.0, 6.0, 0.1).log().group("Straight Line"),
            num("repeat", "Repeat every", "s", 0.0, 120.0, 0.0, 0.1).group("Straight Line"),
            num("radius", "Radius", "m", 0.1, 200.0, 4.0, 0.01).log().group("Circle"),
            num("start_angle", "Starting angle", "°", 0.0, 360.0, 270.0, 1.0).group("Circle"),
            num("center", "Center in front by", "m", 0.0, 200.0, 0.0, 0.1).group("Circle"),
            choice("turn", "Turning", &["Clockwise", "Counterclockwise"], 0).group("Circle"),
            toggle("volume", "Adjust volume by distance", true).group("Listener"),
            toggle("pan", "Adjust pan by direction", true).group("Listener"),
            toggle("air", "Air absorption", true).group("Listener"),
        ],
    }
}

/// Where the source is, as a function of time.
#[derive(Debug, Clone, Copy)]
struct Path {
    circle: bool,
    speed: f64, // m/s
    // Straight line.
    start: f64,
    dir: (f64, f64),
    near: (f64, f64),
    repeat: f64,
    // Circle.
    radius: f64,
    angle0: f64,
    center: f64,
    sense: f64,
}

impl Path {
    fn from(p: &Params) -> Self {
        let a = p.get("direction").to_radians();
        let passes = p.get("passes");
        Path {
            circle: p.index("path") == 1,
            speed: p.get("speed") / 3.6,
            start: p.get("distance"),
            dir: (a.cos(), a.sin()),
            near: (-a.sin() * passes, a.cos() * passes),
            repeat: p.get("repeat"),
            radius: p.get("radius").max(0.01),
            angle0: p.get("start_angle").to_radians(),
            center: p.get("center"),
            sense: if p.index("turn") == 1 { -1.0 } else { 1.0 },
        }
    }

    fn at(&self, t: f64) -> (f64, f64) {
        if self.circle {
            let th = self.angle0 + self.sense * self.speed / self.radius * t;
            (self.radius * th.sin(), self.center + self.radius * th.cos())
        } else {
            let t = if self.repeat > 0.0 { t.rem_euclid(self.repeat) } else { t };
            let s = -self.start + self.speed * t;
            (self.near.0 + self.dir.0 * s, self.near.1 + self.dir.1 * s)
        }
    }

    fn distance(&self, t: f64) -> f64 {
        let (x, y) = self.at(t);
        (x * x + y * y).sqrt().max(0.1)
    }

    /// The nearest the path comes to the listener.
    fn nearest(&self) -> f64 {
        if self.circle {
            return (self.center - self.radius).abs().max(0.1);
        }
        // Along the line from -start, as far as it gets before repeating.
        let end = if self.repeat > 0.0 { -self.start + self.speed * self.repeat } else { f64::INFINITY };
        let s = 0f64.clamp(-self.start, end);
        let (x, y) = (self.near.0 + self.dir.0 * s, self.near.1 + self.dir.1 * s);
        (x * x + y * y).sqrt().max(0.1)
    }
}

pub struct Doppler {
    rate: u32,
    path: Path,
    volume: bool,
    pan: bool,
    air: bool,
    /// The source (both sides summed), a ring of a power-of-two length.
    ring: Vec<f32>,
    mask: usize,
    write: usize,
    /// Time since the start, in frames.
    n: u64,
    latency: usize,
    d0: f64,
    nearest: f64,
    lp: [f32; 2],
    lp_k: f32,
}

impl Doppler {
    pub fn new(p: &Params, rate: u32) -> Self {
        let path = Path::from(p);
        let d0 = path.distance(0.0);
        let nearest = path.nearest();
        let latency = ((d0 - nearest).max(0.0) / SPEED_OF_SOUND * rate as f64).ceil() as usize;
        let len = (latency + (MAX_DELAY_S * rate as f64) as usize + 8).next_power_of_two();
        let mut d = Doppler {
            rate,
            path,
            volume: true,
            pan: true,
            air: true,
            ring: vec![0.0; len],
            mask: len - 1,
            write: 0,
            n: 0,
            latency,
            d0,
            nearest,
            lp: [0.0; 2],
            lp_k: 0.0,
        };
        d.set(p);
        d
    }

    fn set(&mut self, p: &Params) {
        self.path = Path::from(p);
        // The latency stays what it was built with; the rest follows.
        self.d0 = self.path.distance(0.0);
        self.nearest = self.path.nearest();
        self.volume = p.on("volume");
        self.pan = p.on("pan");
        self.air = p.on("air");
    }

    #[inline]
    fn read(&self, back: f64) -> f32 {
        // Cubic (Hermite) between the four nearest samples.
        let back = back.clamp(1.0, (self.ring.len() - 4) as f64);
        let pos = self.write as f64 - back;
        let i = pos.floor();
        let fr = (pos - i) as f32;
        let i = i as isize;
        let at = |k: isize| self.ring[(i + k).rem_euclid(self.ring.len() as isize) as usize];
        let (xm, x0, x1, x2) = (at(-1), at(0), at(1), at(2));
        let c1 = 0.5 * (x1 - xm);
        let c2 = xm - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
        let c3 = 0.5 * (x2 - xm) + 1.5 * (x0 - x1);
        ((c3 * fr + c2) * fr + c1) * fr + x0
    }
}

impl Processor for Doppler {
    fn process(&mut self, buf: &mut [f32]) {
        let rate = self.rate as f64;
        let mut gains = (1.0f32, 1.0f32);
        let mut level = 1.0f32;
        for (k, f) in buf.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            self.ring[self.write] = flush((f[0] + f[1]) * 0.5);
            self.write = (self.write + 1) & self.mask;
            let t = self.n as f64 / rate;
            let (x, y) = self.path.at(t);
            let d = (x * x + y * y).sqrt().max(0.1);
            let back = self.latency as f64 + (d - self.d0) / SPEED_OF_SOUND * rate;
            let s = self.read(back + 1.0);
            // Level, pan and air change slowly: worked out every 32 frames.
            if k % 32 == 0 {
                level = if self.volume { (self.nearest / d).min(1.0) as f32 } else { 1.0 };
                gains = if self.pan {
                    let p = (x / d).clamp(-1.0, 1.0);
                    let th = (p + 1.0) * PI / 4.0;
                    (th.cos() as f32 * std::f32::consts::SQRT_2, th.sin() as f32 * std::f32::consts::SQRT_2)
                } else {
                    (1.0, 1.0)
                };
                let fc = if self.air { 20_000.0 / (1.0 + d / 40.0) } else { 22_000.0 };
                let fc = fc.min(rate * 0.45);
                self.lp_k = (-2.0 * PI * fc / rate).exp() as f32;
            }
            let v = flush(s * level);
            for (c, g) in [gains.0, gains.1].into_iter().enumerate() {
                self.lp[c] = flush(v * g + (self.lp[c] - v * g) * self.lp_k);
            }
            if self.air {
                f[0] = self.lp[0];
                f[1] = self.lp[1];
            } else {
                f[0] = v * gains.0;
                f[1] = v * gains.1;
            }
            self.n += 1;
        }
    }

    fn latency(&self) -> usize {
        self.latency
    }

    fn reset(&mut self) {
        self.ring.iter_mut().for_each(|s| *s = 0.0);
        self.write = 0;
        self.n = 0;
        self.lp = [0.0; 2];
    }

    fn update(&mut self, p: &Params) -> bool {
        self.set(p);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::parts::tests::{defaults, rms, tone};

    /// The frequency of a stretch of the left side, by zero crossings.
    fn freq(buf: &[f32], rate: u32) -> f64 {
        let l: Vec<f32> = buf.chunks(2).map(|f| f[0]).collect();
        let ups = l.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        ups as f64 * rate as f64 / l.len() as f64
    }

    #[test]
    fn a_passing_source_rises_then_falls_and_is_loudest_near() {
        let rate = 48_000;
        let mut p = defaults(ID);
        p.set("speed", 100.0);
        p.set("distance", 50.0);
        p.set("passes", 3.0);
        p.set("air", 0.0);
        let mut buf = tone(rate, 3.6, 1000.0, 0.5);
        let mut d = Doppler::new(&p, rate);
        let lat = d.latency();
        for b in buf.chunks_mut(512) {
            d.process(b);
        }
        let buf = &buf[lat * 2..];
        // 100 km/h is 27.8 m/s: it is nearest at 1.8 s.
        let sec = |a: f64, b: f64| &buf[(a * rate as f64) as usize * 2..(b * rate as f64) as usize * 2];
        let coming = freq(sec(0.2, 0.8), rate);
        let going = freq(sec(2.8, 3.4), rate);
        let want_up = 1000.0 * SPEED_OF_SOUND / (SPEED_OF_SOUND - 27.78);
        let want_down = 1000.0 * SPEED_OF_SOUND / (SPEED_OF_SOUND + 27.78);
        assert!((coming - want_up).abs() < 15.0, "{coming} vs {want_up}");
        assert!((going - want_down).abs() < 15.0, "{going} vs {want_down}");
        assert!(rms(sec(1.6, 2.0)) > rms(sec(0.2, 0.6)) * 3.0);
    }

    #[test]
    fn it_pans_from_the_side_it_comes_from() {
        let rate = 48_000;
        let mut p = defaults(ID);
        p.set("air", 0.0);
        p.set("volume", 0.0);
        let mut buf = tone(rate, 0.5, 300.0, 0.5);
        let mut d = Doppler::new(&p, rate);
        for b in buf.chunks_mut(512) {
            d.process(b);
        }
        // Direction 0: left to right, so it starts on the left.
        let tail = &buf[buf.len() / 2..];
        let (l, r): (Vec<f32>, Vec<f32>) = tail.chunks(2).map(|f| (f[0], f[1])).unzip();
        assert!(rms(&l) > rms(&r) * 4.0);
    }

    #[test]
    fn a_circle_comes_round_again() {
        let mut p = defaults(ID);
        p.set("path", 1.0);
        let path = Path::from(&p);
        let period = 2.0 * PI * path.radius / path.speed;
        let (a, b) = (path.at(0.3), path.at(0.3 + period));
        assert!((a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6);
    }
}
