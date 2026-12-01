// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The effects made faster sound as they did before: their output on a
//! fixed signal is checked against fingerprints taken from the code as
//! it was before each speed-up (the same build otherwise). Bit for bit
//! where the change only skips work whose result was known (a flat
//! filter section, a sine times zero, a gain worked out again unchanged,
//! a window shifted along instead of read in place); within rounding
//! where sums are added in another order (Tube Master's filters).
//!
//! The fingerprints were taken on one Windows PC. `sin`, `exp`, `tanh`
//! and the like round differently in the last bit on other machines (the
//! system's maths library picks its code by CPU, and Linux and macOS have
//! libraries of their own; the test signal itself uses `sin`), so by
//! default every effect is checked within rounding. Bit for bit, as when
//! checking a speed-up on the PC that took them:
//! `AF2_STRICT_FINGERPRINTS=1 cargo test -p af2-fx --test same_sound`.
//!
//! `AF2_PRINT_FINGERPRINTS=1 cargo test -p af2-fx --test same_sound --
//! --nocapture` prints the table afresh.

/// (effect, settings changed from the defaults, rate).
const CASES: &[(&str, &[(&str, f64)], u32)] = &[
    ("af.amp_model", &[], 48_000),
    (
        "af.amp_model",
        &[("bass", 4.0), ("room", 30.0), ("double", 40.0)],
        44_100,
    ),
    ("af.tube_preamp", &[], 48_000),
    (
        "af.tube_preamp",
        &[("low", 3.0), ("transformer", 0.0)],
        96_000,
    ),
    ("af.vox_strip", &[], 48_000),
    (
        "af.vox_strip",
        &[
            ("deess", 60.0),
            ("air", 60.0),
            ("tone_on", 1.0),
            ("dyn_on", 1.0),
        ],
        44_100,
    ),
    ("af.echo", &[], 48_000),
    ("af.echo", &[("depth", 40.0), ("kind", 1.0)], 44_100),
    (
        "af.echo",
        &[("kind", 3.0), ("l_time", -20.0), ("r_time", 15.0)],
        48_000,
    ),
    ("af.phase_rotate", &[], 48_000),
    (
        "af.phase_rotate",
        &[("angle", 45.0), ("delay", 2.0)],
        96_000,
    ),
    ("af.dynamics", &[], 48_000),
    (
        "af.dynamics",
        &[("threshold", -30.0), ("ratio", 6.0), ("linked", 0.0)],
        44_100,
    ),
    ("af.deesser", &[], 48_000),
    ("af.deesser", &[("threshold", -50.0)], 44_100),
    ("af.speech_leveler", &[], 48_000),
    ("af.breath_gate", &[], 48_000),
    ("af.breath_gate", &[("threshold", -20.0)], 44_100),
    ("af.tube_master", &[], 48_000),
    ("af.tube_master", &[("gain", 6.0), ("sat", 1.0)], 96_000),
];

/// Effects whose speed-up adds sums in another order: within rounding.
const ROUNDED: &[&str] = &["af.tube_master"];

/// A second of a voice-like test signal: two tones, noise bursts (the
/// "s"es) and pauses, stereo, at -12 to -3 dBFS.
fn signal(rate: u32) -> Vec<f32> {
    let n = rate as usize;
    let mut s = 0x0bad_5eedu32;
    let mut out = Vec::with_capacity(n * 2);
    for i in 0..n {
        let t = i as f32 / rate as f32;
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        let white = s as f32 / u32::MAX as f32 - 0.5;
        let phrase = (t * 2.5).fract();
        let voice = if phrase < 0.6 {
            0.3 * (std::f32::consts::TAU * 180.0 * t).sin()
                + 0.15 * (std::f32::consts::TAU * 1310.0 * t).sin()
        } else {
            0.0
        };
        let ess = if (0.45..0.6).contains(&phrase) {
            0.4 * white
        } else {
            0.002 * white
        };
        let v = voice + ess;
        out.push(v);
        out.push(v * 0.8 - 0.05 * white);
    }
    out
}

struct Print {
    hash: u64,
    energy: f64,
    samples: [f32; 16],
}

fn fingerprint(id: &str, set: &[(&str, f64)], rate: u32) -> Print {
    let saved: Vec<(String, f64)> = set.iter().map(|(k, v)| (k.to_string(), *v)).collect();
    let p = af2_fx::params_from(id, &saved).unwrap();
    let mut fx = af2_fx::build(id, rate, &p).unwrap();
    let mut buf = signal(rate);
    let mut at = 0;
    let mut k = 0;
    while at < buf.len() {
        let n = ([512usize, 1, 480, 2048, 33][k % 5] * 2).min(buf.len() - at);
        fx.process(&mut buf[at..at + n]);
        at += n;
        k += 1;
    }
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for v in &buf {
        hash = (hash ^ u64::from(v.to_bits())).wrapping_mul(0x100_0000_01b3);
    }
    let energy = buf.iter().map(|v| f64::from(*v) * f64::from(*v)).sum();
    let mut samples = [0.0f32; 16];
    for (j, s) in samples.iter_mut().enumerate() {
        *s = buf[(buf.len() / 17) * (j + 1)];
    }
    Print {
        hash,
        energy,
        samples,
    }
}

/// Taken from the code before the speed-ups.
#[rustfmt::skip]
const BEFORE: &[(u64, f64, [f32; 16])] = &[
    (0xd8855224a4a4c1aa, 3.1588908817755528e3, [-0.3749626, 0.21642616, -0.23141907, 0.02134686, 0.00051133754, 0.0056695635, 0.41525, -0.12813109, 0.28687614, 0.09458265, 0.06147141, -0.0014327224, 0.0008858793, 0.111647435, -0.25001207, -0.18378536]),
    (0x8fbd8cce2f8feca0, 4.438673514046687e3, [-0.3462867, 0.2998286, -0.21839714, 0.16240497, 0.0064401566, 0.0034537292, 0.30510485, -0.1924274, 0.32009408, 0.010312725, 0.04221335, -0.010624417, -0.0064835735, 0.24506593, -0.26129282, -0.073777184]),
    (0xe2b98945616a057e, 2.057966588392797e3, [-0.12795508, 0.25833482, -0.15634999, 0.32230055, -0.0011048708, 0.00013550115, 0.22064795, -0.18452345, 0.24619786, -0.24291776, -0.027213275, 0.00016921901, 0.004140202, 0.14002852, -0.24870749, 0.060551457]),
    (0x6a74b283bce4757d, 4.302005558548176e3, [-0.12098317, 0.2514057, -0.19311392, 0.3292593, -0.00075037184, 0.00012491291, 0.23676792, -0.18500566, 0.27827382, -0.17199527, -0.011312453, -0.0012479876, 0.00017642757, 0.14201364, -0.28406614, 0.08664977]),
    (0xc83a1a9ceb4c08c7, 4.327323940179957e3, [-0.105959326, 0.42756748, -0.16972329, 0.37930578, 0.012303222, -0.0009723813, 0.28371814, -0.29640707, 0.25947037, -0.18161911, -0.025034133, -0.00041438983, -0.02266571, 0.19669513, -0.352148, 0.109304786]),
    (0xf539f1a980e89d29, 3.8691619455576865e3, [-0.13774447, 0.41305608, -0.20017827, 0.3642904, 0.00038692463, -3.3519784e-5, 0.38059795, -0.25938174, 0.34610203, -0.33610177, -0.00027752318, -0.0003380854, -0.0002692754, 0.18358794, -0.4765688, 0.08087595]),
    (0xc7ead859885ce6c1, 4.122463321882146e3, [-0.09032638, 0.36829734, -0.146456, 0.33195314, 0.011245616, -0.07068146, 0.24901566, -0.36167216, 0.28487825, -0.22889817, -0.023296539, 0.0030261625, -0.07643147, 0.3085554, -0.36409542, 0.17539118]),
    (0x6b13c212a7372e60, 3.256576387267129e3, [-0.107000746, 0.36310184, -0.1698762, 0.2482543, 0.0006324637, 0.05096139, 0.19827914, -0.23276694, 0.30444857, -0.41779298, -0.00011586743, -0.02692293, -0.044265576, 0.23615353, -0.50554687, 0.09065203]),
    (0x02d240874464b0f0, 3.0899696877190927e3, [0.3660978, 0.36829734, 0.18965246, 0.33195314, -0.0051338333, -0.00083274505, -0.012172881, -0.25418967, -0.13237926, -0.1574345, 0.09996759, -0.0003991653, -0.010157032, 0.15985337, -0.017634762, 0.09441306]),
    (0x65612856f9b50cfd, 2.946613949694288e3, [-0.04160759, 0.15393388, 0.22684158, -0.10967484, -0.012838054, -8.028689e-5, -0.015264185, -0.017256748, -0.24163911, 0.1485817, -0.24337354, 0.00018296021, 0.014849686, -0.0009409099, 0.13411793, -0.26537377]),
    (0x3bddfd0f9278bf98, 5.863052344803314e3, [-0.39811343, 0.1512108, -0.3895104, -0.15127128, 0.000492219, 0.00025328036, -0.0013927573, -0.22173622, 0.32055542, 0.076788485, -0.085442334, 0.00060325075, 0.0007408612, 0.0007950689, -0.14872304, -0.028491333]),
    (0x17d821bb15126228, 7.805955037736964e2, [-0.045442685, 0.17297342, -0.06762448, 0.14409302, 0.0062702005, -0.00056120666, 0.14079612, -0.12301992, 0.10357021, -0.071547695, -0.0109136775, -0.00023356295, -0.013377305, 0.08982085, -0.14343855, 0.043678626]),
    (0x977141497e999515, 1.2191901875334744e2, [-0.018504057, 0.056059398, -0.02558979, 0.034542814, 0.00015912064, -0.00016331913, 0.084960885, -0.037982535, 0.044257794, -0.05574446, -2.4817164e-5, -0.00024820847, -0.00022221544, 0.033177007, -0.06381152, 0.010861243]),
    (0xb845a11a7172d02d, 3.073878021711619e3, [-0.14569284, 0.27754977, -0.17438501, 0.36176142, 0.0067185806, -0.0005704458, 0.25645164, -0.17018628, 0.3086287, -0.20925598, -0.011488873, 0.0001553138, -0.011735855, 0.14846964, -0.33417195, 0.050708544]),
    (0xc4c432af0726ac5c, 2.806618238484075e3, [-0.17244332, 0.272226, -0.23462017, 0.33672342, 1.7176868e-5, 0.00027050715, 0.32305267, -0.15676492, 0.38037705, -0.19791207, 0.00020864743, -0.0004925155, 5.730675e-6, 0.15683655, -0.4321417, 0.04454844]),
    (0x263f9b719a0cef42, 2.5502904831406076e3, [-0.08978277, 0.35744315, -0.13842979, 0.30510515, 0.010127074, -0.00074919726, 0.20638694, -0.22915554, 0.1972591, -0.13570432, -0.020286113, -0.00033125622, -0.016043682, 0.1354922, -0.25307003, 0.07746158]),
    (0x281ceeda10a66947, 3.14774835707227e3, [-0.09032638, 0.36829734, -0.146456, 0.33195314, 0.011245616, -0.00083274505, 0.22606134, -0.25418967, 0.223579, -0.1574345, -0.024126874, -0.0003991653, -0.019214325, 0.15985337, -0.3024951, 0.09441306]),
    (0x535bca5538a69cab, 2.8742360051160913e3, [-0.10701884, 0.36310804, -0.16986851, 0.248238, 0.0006281293, -0.00010260498, 0.29514325, -0.23320615, 0.29223302, -0.37646097, -0.00016073692, -0.0008769719, -8.334514e-5, 0.1492919, -0.40523964, 0.07191217]),
    (0xb5fc81dc388c6508, 1.8752854428307892e3, [-0.01717329, -0.09898095, -0.17886737, 0.17053495, -0.0073544895, 0.000120677345, -0.030999538, 0.05540709, 0.24723612, -0.030179385, -0.00048469426, 8.9190085e-5, -0.00039582234, 0.064354725, -0.20239906, 0.13855314]),
    (0xe74af51722bc4235, 1.382338525747432e4, [0.08499463, 0.2797845, -0.42175916, 0.18282078, -0.0028739767, 0.00015194375, -0.16021606, -0.4601874, 0.2816299, -0.4216776, -0.018484317, -0.0037070545, -0.0020662057, 0.56560284, -0.243687, 0.5878386]),
];

#[test]
fn the_faster_effects_sound_as_they_did() {
    if std::env::var("AF2_PRINT_FINGERPRINTS").is_ok() {
        for (id, set, rate) in CASES {
            let p = fingerprint(id, set, *rate);
            println!("    (0x{:016x}, {:e}, {:?}),", p.hash, p.energy, p.samples);
        }
        return;
    }
    assert_eq!(BEFORE.len(), CASES.len(), "a fingerprint for every case");
    let strict = std::env::var_os("AF2_STRICT_FINGERPRINTS").is_some();
    for ((id, set, rate), (hash, energy, samples)) in CASES.iter().zip(BEFORE) {
        let p = fingerprint(id, set, *rate);
        if ROUNDED.contains(id) || !strict {
            assert!(
                (p.energy - energy).abs() <= 1e-5 * energy.max(1e-9),
                "{id} {set:?}: energy {} vs {energy}",
                p.energy
            );
            for (a, b) in p.samples.iter().zip(samples) {
                assert!((a - b).abs() <= 1e-5, "{id} {set:?}: {a} vs {b}");
            }
        } else {
            assert_eq!(p.hash, *hash, "{id} {set:?}: not bit for bit as before");
        }
    }
}
