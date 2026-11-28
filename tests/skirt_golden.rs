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

/// `polar_loop` against the reference implementation (tools/polar_loop_oracle.py, numpy 1.26), on the golden skirt:
/// raw, and with y / sy (the belt path). `SG_DIR` must contain skirt-pos.bin and polar-oracle.json.
#[test]
#[ignore]
fn polar_loop_matches_reference() {
    let d = std::env::var("SG_DIR").unwrap();
    let gold: Vec<f32> = std::fs::read(format!("{d}/skirt-pos.bin")).unwrap().chunks(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let pos: Vec<[f32; 3]> = gold.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
    let (n, rings) = (128usize, 43usize);
    let mut idx = vec![];
    for k in 0..rings - 1 {
        for i in 0..n {
            let (a, b) = ((k * n + i) as u32, (k * n + (i + 1) % n) as u32);
            idx.push([a, a + n as u32, b]);
            idx.push([b, a + n as u32, b + n as u32]);
        }
    }
    let oracle: Value = serde_json::from_slice(&std::fs::read(format!("{d}/polar-oracle.json")).unwrap()).unwrap();
    let sy = 1.000249995f64;
    let mut scaled = pos.clone();
    for p in scaled.iter_mut() { p[1] /= sy as f32; }
    for (name, mesh) in [("raw", &pos), ("scaled", &scaled)] {
        for y in ["0.918", "0.94", "0.962"] {
            let want: Vec<f64> = oracle[name][y].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
            let (_, got) = skirtgen::polar_loop(mesh, &idx, y.parse().unwrap(), n, [0.0, 0.008], false).unwrap();
            let (_, got64) = skirtgen::polar_loop(mesh, &idx, y.parse().unwrap(), n, [0.0, 0.008], true).unwrap();
            let want64: Vec<f64> = oracle[&format!("{name}64")][y].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
            let w64 = (0..n).map(|i| (got64[i] - want64[i]).abs()).fold(0.0, f64::max);
            eprintln!("{name:6} y={y:6}: float64 variant vs numpy-float64 reference: max diff {:.3e} m", w64);
            let (mut worst, mut at) = (0f64, 0);
            for i in 0..n { let e = (got[i] - want[i]).abs(); if e > worst { worst = e; at = i; } }
            eprintln!("{name:6} y={y:6}: max |rust - reference| = {:.6} mm (bin {at})", worst * 1000.0);
        }
    }
}

/// Pooled per-bin maxima (before gap fill and smoothing) against `oracle-bins-raw.json`.
#[test]
#[ignore]
fn polar_bins_match_reference() {
    let d = std::env::var("SG_DIR").unwrap();
    let gold: Vec<f32> = std::fs::read(format!("{d}/skirt-pos.bin")).unwrap().chunks(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let pos: Vec<[f32; 3]> = gold.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
    let n = 128usize;
    let mut idx = vec![];
    for k in 0..42 {
        for i in 0..n {
            let (a, b) = ((k * n + i) as u32, (k * n + (i + 1) % n) as u32);
            idx.push([a, a + n as u32, b]);
            idx.push([b, a + n as u32, b + n as u32]);
        }
    }
    let oracle: Value = serde_json::from_slice(&std::fs::read(format!("{d}/oracle-bins-raw.json")).unwrap()).unwrap();
    for y in ["0.918", "0.94", "0.962"] {
        let want: Vec<f64> = oracle[y].as_array().unwrap().iter().map(|v| v.as_f64().unwrap_or(f64::NAN)).collect();
        let got = skirtgen::polar_bins(&pos, &idx, y.parse().unwrap(), n, [0.0, 0.008], false);
        let bad: Vec<(usize, f64, f64)> = (0..n).filter(|&i| (got[i] - want[i]).abs() > 1e-9 || got[i].is_nan() != want[i].is_nan()).map(|i| (i, got[i] * 1000.0, want[i] * 1000.0)).collect();
        eprintln!("y={y}: {} of {n} bins differ: {:?}", bad.len(), &bad[..bad.len().min(6)]);
    }
}
