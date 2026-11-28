use serde_json::{json, Value};
use vrm_pen::skirtgen::{self, Config};

fn cfg(extra: Value) -> Config {
    let mut c = json!({"skin_material_substr":"Body_00_SKIN","top":1.030,"hem":0.518,"ring_step":0.012,"segments":128,"centre":[0.0,0.008],
      "ease_profile":[[0.518,0.060],[0.60,0.038],[0.70,0.022],[0.80,0.012],[0.88,0.009],[0.92,0.010],[0.97,0.010],[1.03,0.011]],
      "ease_scale":1.0,"front_ease":0.0,"wave":[[3,0.0042],[5,0.0026],[8,0.0014]],"wave_fade_top":0.593,"hips_ref":0.841});
    for (k, v) in extra.as_object().unwrap() { c[k] = v.clone(); }
    Config::parse(&c).unwrap()
}

/// Diagnostic against the reference outputs; ignored by default. Prepare the inputs with
/// `python tools/skirt_golden_prep.py loops-raimu-face1body1.npz skirt-pos-ease10.npy <dir>` and run
/// `SG_DIR=<dir> cargo test --release --test skirt_golden -- --ignored --nocapture`.
#[test]
#[ignore]
fn golden() {
    let d = std::env::var("SG_DIR").unwrap();
    let l: Value = serde_json::from_slice(&std::fs::read(format!("{d}/loops.json")).unwrap()).unwrap();
    let rows = |k: &str| -> Vec<Vec<f64>> { l[k].as_array().unwrap().iter().map(|r| r.as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect()).collect() };
    let (sm, raw) = (rows("smoothed"), rows("raw"));
    let ys: Vec<f64> = l["ys"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
    // (1) smoothing of the raw contour against the reference's smoothed contour
    let mut worst = 0f64;
    for k in 0..43 {
        let mine = skirtgen::smooth_contour(&raw[k]);
        for i in 0..128 { worst = worst.max((mine[i] - sm[k][i]).abs()); }
    }
    eprintln!("smooth_contour(raw) vs smoothed: max abs diff {:.3e} m", worst);
    // (2) downstream loft against skirt_pos
    let gold: Vec<f32> = std::fs::read(format!("{d}/skirt-pos.bin")).unwrap().chunks(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let loops: Vec<(Vec<f64>, Vec<f64>)> = (0..43).map(|k| (sm[k].clone(), raw[k].clone())).collect();
    let s = ys[0] / 0.518; // hips scale of the reference run (hem is scaled, the ring step is not)
    eprintln!("hips scale s = {s:.9}  (hips_y = {:.7})", s * 0.841);
    let ys_mine = skirtgen::ring_heights(0.518 * s, 1.030 * s, 0.012);
    eprintln!("ring heights: mine {} vs ref {} ; max |dy| {:.3e}", ys_mine.len(), ys.len(), ys.iter().zip(&ys_mine).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max));
    let m = skirtgen::loft_from_loops(&loops, &ys, &cfg(json!({})), s).unwrap();
    let (mut dmax, mut at) = (0f64, 0usize);
    for (i, p) in m.pos.iter().enumerate() {
        for a in 0..3 {
            let e = (p[a] as f64 - gold[i * 3 + a] as f64).abs();
            if e > dmax { dmax = e; at = i; }
        }
    }
    eprintln!("loft_from_loops vs skirt_pos: max dev {:.4} mm at vertex {at} (ring {}, seg {})", dmax * 1000.0, at / 128, at % 128);
    let bytes: Vec<u8> = m.pos.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
    let goldb: Vec<u8> = gold.iter().flat_map(|v| v.to_le_bytes()).collect();
    eprintln!("byte-identical: {}", bytes == goldb);
}
