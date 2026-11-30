//! Renders the built-in drum kits to WAV: a short groove per kit (kick,
//! snare, hats, a tom fill and a crash) and every General MIDI drum key
//! in order, 0.4 s apart. Prints each key's peak for balancing. Then a
//! mixed kit (AF2 Drums' mix and match): the bedroom kick and snare with
//! the lo-fi hats.
//! `cargo run -p af2-engine --example render_drum_kits -- <out dir>`.
use af2_core::drums::{gm_drum_name, DrumKit, DrumPart, GM_DRUM_FIRST, GM_DRUM_LAST};
use af2_core::midi::Instrument;
use af2_engine::synth::{note, Note, Synth};

const RATE: u32 = 48_000;

fn wav(path: &std::path::Path, l: &[f32], r: &[f32]) {
    let n = l.len() as u32;
    let mut b = Vec::with_capacity(44 + l.len() * 4);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + n * 4).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&RATE.to_le_bytes());
    b.extend_from_slice(&(RATE * 4).to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(n * 4).to_le_bytes());
    for i in 0..l.len() {
        for v in [l[i], r[i]] {
            b.extend_from_slice(&((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
        }
    }
    std::fs::write(path, b).unwrap();
}

fn render(inst: Instrument, notes: Vec<Note>, secs: f64) -> (Vec<f32>, Vec<f32>) {
    let mut s = Synth::new(inst, notes, RATE);
    let n = (secs * RATE as f64) as usize;
    let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
    let dt = 1.0 / RATE as f64;
    let mut done = 0;
    while done < n {
        let m = (n - done).min(256);
        s.render(
            done as f64 * dt,
            dt,
            &mut l[done..done + m],
            &mut r[done..done + m],
        );
        done += m;
    }
    (l, r)
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

fn db(x: f32) -> f32 {
    20.0 * x.max(1e-9).log10()
}

/// Four bars at 92 BPM: a groove, a tom fill into a crash.
fn groove() -> Vec<Note> {
    let beat = 60.0 / 92.0;
    let s16 = beat / 4.0;
    let mut v = Vec::new();
    let mut hit = |step: usize, key: u8, vel: u8| {
        let t = step as f64 * s16;
        v.push(note(t, t + s16 * 0.5, key, vel, 0.0));
    };
    for bar in 0..4 {
        let b = bar * 16;
        // Kick on 1, the "and" of 2, and 3 (and a pickup in bar 2).
        hit(b, 36, 112);
        hit(b + 6, 36, 92);
        hit(b + 8, 36, 108);
        if bar == 1 {
            hit(b + 15, 36, 70);
        }
        // Snare on 2 and 4, a ghost note before 4.
        hit(b + 4, 38, 108);
        if bar < 3 {
            hit(b + 12, 38, 110);
            hit(b + 11, 38, 38);
        }
        // Hats in eighths, accented on the beat; an open hat at bar ends.
        let last = if bar == 3 { 8 } else { 16 };
        for e in (0..last).step_by(2) {
            if bar < 3 && e == 14 {
                hit(b + e, 46, 86);
            } else {
                hit(b + e, 42, if e % 4 == 0 { 92 } else { 64 });
            }
        }
        if bar == 2 {
            hit(b + 12, 39, 90);
        }
    }
    // The fill: toms down in sixteenths through beat 4 of bar 4.
    let b = 48;
    for (i, k) in [50u8, 50, 48, 47, 45, 43, 41, 41].into_iter().enumerate() {
        hit(b + 8 + i, k, 96 + (i as u8 % 2) * 14);
    }
    // And the crash with a kick on the next downbeat.
    hit(64, 49, 120);
    hit(64, 36, 118);
    v.sort_by(|a, b| a.start.total_cmp(&b.start));
    v
}

fn main() {
    let out = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or("drums".into()));
    std::fs::create_dir_all(&out).unwrap();
    // The synth's default chord, for the level comparison.
    let chord = render(
        Instrument::default(),
        vec![
            note(0.0, 1.9, 60, 100, 0.0),
            note(0.0, 1.9, 64, 100, 0.0),
            note(0.0, 1.9, 67, 100, 0.0),
        ],
        2.0,
    );
    println!(
        "synth chord: peak {:.1} dB, rms {:.1} dB",
        db(peak(&chord.0)),
        db(rms(&chord.0))
    );
    for kit in DrumKit::ALL {
        let inst = Instrument {
            kit: Some(kit),
            ..Instrument::default()
        };
        let file = kit.name().replace("-fi", "fi").replace(' ', "_");
        let g = groove();
        let end = g.last().unwrap().start + 3.0;
        let (l, r) = render(inst, g, end);
        println!(
            "{}: groove peak {:.1} dB, rms {:.1} dB",
            kit.name(),
            db(peak(&l).max(peak(&r))),
            db(rms(&l))
        );
        wav(&out.join(format!("{file}.wav")), &l, &r);
        let keys: Vec<Note> = (GM_DRUM_FIRST..=GM_DRUM_LAST)
            .enumerate()
            .map(|(i, k)| note(i as f64 * 0.4, i as f64 * 0.4 + 0.2, k, 110, 0.0))
            .collect();
        let end = keys.len() as f64 * 0.4 + 3.0;
        let (l, r) = render(inst, keys, end);
        wav(&out.join(format!("{file}_All_Keys.wav")), &l, &r);
        for k in GM_DRUM_FIRST..=GM_DRUM_LAST {
            let (l, r) = render(inst, vec![note(0.0, 0.2, k, 110, 0.0)], 1.0);
            print!(
                "{k} {:<16} {:>6.1}  ",
                gm_drum_name(k),
                db(peak(&l).max(peak(&r)))
            );
            if (k - GM_DRUM_FIRST) % 3 == 2 {
                println!();
            }
        }
        println!();
    }
    let mut inst = Instrument {
        kit: Some(DrumKit::BedroomPop),
        ..Instrument::default()
    };
    for p in [DrumPart::HiHats] {
        inst.kit_mix.part_mut(p).source = Some(DrumKit::LofiPop);
    }
    let g = groove();
    let end = g.last().unwrap().start + 3.0;
    let (l, r) = render(inst, g, end);
    println!(
        "Mixed (bedroom kick/snare/toms/cymbals, lo-fi hats): groove peak {:.1} dB, rms {:.1} dB",
        db(peak(&l).max(peak(&r))),
        db(rms(&l))
    );
    wav(
        &out.join("Mixed_Kit_Bedroom_Kick_Snare_Lofi_Hats.wav"),
        &l,
        &r,
    );
}
