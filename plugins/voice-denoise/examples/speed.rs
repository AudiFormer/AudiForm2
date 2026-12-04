//! How fast one stereo frame runs: `cargo run --release --example speed`.
use af2_voice_denoise::{denoise::Denoiser, model};
fn main() {
    for twin in [false, true] {
        let mut d = Denoiser::new(model().unwrap());
        let mut s = 0x1234_5678u32;
        let mut rnd = || { s ^= s << 13; s ^= s >> 17; s ^= s << 5; (s as f32 / u32::MAX as f32 - 0.5) * 0.2 };
        let frames = 3000; // 30 s
        let l: Vec<f32> = (0..frames * 480).map(|_| rnd()).collect();
        let r: Vec<f32> = if twin { l.clone() } else { (0..frames * 480).map(|_| rnd()).collect() };
        let (mut a, mut b) = ([0f32; 480], [0f32; 480]);
        let t = std::time::Instant::now();
        for f in 0..frames {
            d.process([&l[f * 480..][..480], &r[f * 480..][..480]], [&mut a, &mut b]);
        }
        let secs = t.elapsed().as_secs_f64();
        println!("{}: 30 s of audio in {:.3} s = {:.2}% of one core", if twin { "same sound both sides" } else { "two different sides" }, secs, secs / 30.0 * 100.0);
    }
}
