//! Measures a real plug-in's delay against the latency it reports.
//! Ignored: `AF2_LAT_VST3=<.vst3>`.

use std::path::PathBuf;
use std::sync::Arc;

use af2_vst3::host::module::Module;
use af2_vst3::host::plugin::Plugin;

#[test]
#[ignore]
fn a_plugin_delays_by_what_it_reports() {
    let Some(b) = std::env::var_os("AF2_LAT_VST3") else {
        return;
    };
    af2_vst3::host::init_com();
    let module = Arc::new(Module::open(&PathBuf::from(b)).expect("opens"));
    let cid = module.audio_classes()[0].cid;
    let rate = 48_000.0;
    // AF2_LAT_PARAMS="1=0.98,2=0.42": controls set before it plays.
    let params: Vec<(u32, f64)> = std::env::var("AF2_LAT_PARAMS")
        .unwrap_or_default()
        .split(',')
        .filter_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            Some((k.trim().parse().ok()?, v.trim().parse().ok()?))
        })
        .collect();
    let (plugin, mut audio, _loaded) = Plugin::load(&module, &cid, rate, None, &params, &|s| println!("  {s}")).expect("loads");
    let reported = plugin.latency();
    let block = 512usize;
    // Clicks every 0.5 s (a short burst, so a de-esser leaves them be),
    // over 4 s: the delay is where the output best matches the input.
    let n = 48_000 * 4;
    let mut input = vec![0.0f32; n];
    for k in 0..8 {
        let at = 6000 + k * 24_000;
        for i in 0..64 {
            input[at + i] = 0.3 * (i as f32 * 0.2).sin() * (1.0 - i as f32 / 64.0);
        }
    }
    let mut output = vec![0.0f32; n];
    let mut inter = vec![0.0f32; block * 2];
    let mut out = vec![0.0f32; block * 2];
    let mut t = 0;
    while t + block <= n {
        for i in 0..block {
            inter[i * 2] = input[t + i];
            inter[i * 2 + 1] = input[t + i];
        }
        audio.process(&inter, None, &[], &[], &mut out);
        for i in 0..block {
            output[t + i] = out[i * 2];
        }
        t += block;
    }
    let (mut best, mut at) = (f64::MIN, 0usize);
    for lag in 0..8192usize {
        let v: f64 = (0..n - lag).step_by(1).map(|i| input[i] as f64 * output[i + lag] as f64).sum();
        if v > best {
            best = v;
            at = lag;
        }
    }
    println!("reported latency {reported} samples; measured delay {at} samples");
    // Where the energy after the first click lands, in 1 ms steps.
    let start = 6000;
    let e: Vec<f64> = (0..40)
        .map(|k| (start + k * 48..start + (k + 1) * 48).map(|i| (output[i] as f64).powi(2)).sum::<f64>())
        .collect();
    let tot: f64 = e.iter().sum();
    let line: Vec<String> = e.iter().map(|v| format!("{:.0}", 100.0 * v / tot.max(1e-12))).collect();
    println!("energy per ms after the click (%): {}", line.join(" "));
}
