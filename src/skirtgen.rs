//! Skirt loft generator (see SKIRT-GEN-SPEC.md): body contour per height -> loft rings -> pos/nrm/uv/idx.
use crate::glb::{Glb, SkinnedPrim};
use crate::math::V3;
use serde_json::{json, Value};
use std::f64::consts::PI;

type R<T> = Result<T, String>;

pub struct Config {
    pub skin_sub: String,
    pub template_material: String,
    pub hide_prims: Vec<String>,
    pub top: f64,
    pub hem: f64,
    pub ring_step: f64,
    pub segments: usize,
    pub centre: [f64; 2],
    pub ease_profile: Vec<[f64; 2]>,
    pub ease_scale: f64,
    pub front_ease: f64,
    pub wave: Vec<[f64; 2]>,
    pub wave_fade_top: f64,
    pub hips_ref: f64,
}

fn num(v: &Value, k: &str) -> R<f64> {
    v.as_f64().ok_or(format!("config: '{k}' must be a number"))
}
fn pairs(v: &Value, k: &str) -> R<Vec<[f64; 2]>> {
    v.as_array().ok_or(format!("config: '{k}' must be an array"))?.iter().map(|p| Ok([num(&p[0], k)?, num(&p[1], k)?])).collect()
}

impl Config {
    pub fn parse(v: &Value) -> R<Config> {
        let opt = |k: &str, d: f64| v.get(k).map_or(Ok(d), |x| num(x, k));
        Ok(Config {
            skin_sub: v["skin_material_substr"].as_str().ok_or("config: skin_material_substr")?.to_string(),
            template_material: v["template_material"].as_str().unwrap_or("").to_string(),
            hide_prims: v["hide_prims"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
            top: num(&v["top"], "top")?,
            hem: num(&v["hem"], "hem")?,
            ring_step: num(&v["ring_step"], "ring_step")?,
            segments: num(&v["segments"], "segments")? as usize,
            centre: [num(&v["centre"][0], "centre")?, num(&v["centre"][1], "centre")?],
            ease_profile: pairs(&v["ease_profile"], "ease_profile")?,
            ease_scale: opt("ease_scale", 1.0)?,
            front_ease: opt("front_ease", 0.0)?,
            wave: v.get("wave").map_or(Ok(vec![]), |w| pairs(w, "wave"))?,
            wave_fade_top: opt("wave_fade_top", 0.0)?,
            hips_ref: num(&v["hips_ref"], "hips_ref")?,
        })
    }
}

fn median(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    if n % 2 == 1 { s[n / 2] } else { 0.5 * (s[n / 2 - 1] + s[n / 2]) }
}

/// Polar contour r(theta) of the skin triangles at height `y`: (smoothed, raw gap-filled).
pub fn body_loop(tris: &[[V3; 3]], y: f64, segs: usize, c: [f64; 2]) -> R<(Vec<f64>, Vec<f64>)> {
    let mut best = vec![f64::NEG_INFINITY; segs];
    for t in tris {
        let (lo, hi) = t.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, p| (a.0.min(p[1]), a.1.max(p[1])));
        if hi < y - 0.008 || lo > y + 0.008 {
            continue;
        }
        for i in 0..=6 {
            for j in 0..=6 - i {
                let (u, v) = (i as f64 / 6.0, j as f64 / 6.0);
                let w = 1.0 - u - v;
                let p = [0, 1, 2].map(|k| w * t[0][k] + u * t[1][k] + v * t[2][k]);
                if (p[1] - y).abs() >= 0.008 {
                    continue;
                }
                let (dx, dz) = (p[0] - c[0], p[2] - c[1]);
                let r = (dx * dx + dz * dz).sqrt();
                if r >= 0.165 {
                    continue;
                }
                let th = dx.atan2(dz).rem_euclid(2.0 * PI);
                let b = ((th / (2.0 * PI) * segs as f64) as usize).min(segs - 1);
                best[b] = best[b].max(r);
            }
        }
    }
    let covered: Vec<f64> = best.iter().copied().filter(|r| r.is_finite()).collect();
    if covered.len() <= segs / 4 {
        return Err(format!("y={y:.4}: only {} of {segs} contour bins covered", covered.len()));
    }
    let med = median(&covered);
    let valid: Vec<bool> = best.iter().map(|&r| r.is_finite() && r >= 0.55 * med).collect();
    let mut raw = best.clone();
    for i in 0..segs {
        if valid[i] {
            continue;
        }
        let prev = (1..segs).find(|d| valid[(i + segs - d) % segs]).ok_or("no valid contour bins")?;
        let next = (1..segs).find(|d| valid[(i + d) % segs]).ok_or("no valid contour bins")?;
        let (a, b) = (best[(i + segs - prev) % segs], best[(i + next) % segs]);
        raw[i] = a + (b - a) * prev as f64 / (prev + next) as f64;
    }
    let med9: Vec<f64> = (0..segs).map(|i| median(&(0..9).map(|k| raw[(i + segs + k - 4) % segs]).collect::<Vec<_>>())).collect();
    let smooth = (0..segs).map(|i| (0..5).map(|k| med9[(i + segs + k - 2) % segs]).sum::<f64>() / 5.0).collect();
    Ok((smooth, raw))
}

fn interp(x: f64, pts: &[[f64; 2]]) -> f64 {
    if x <= pts[0][0] {
        return pts[0][1];
    }
    for w in pts.windows(2) {
        if x <= w[1][0] {
            return w[0][1] + (w[1][1] - w[0][1]) * (x - w[0][0]) / (w[1][0] - w[0][0]);
        }
    }
    pts[pts.len() - 1][1]
}

#[derive(Default, Debug)]
pub struct Mesh {
    pub pos: Vec<[f32; 3]>,
    pub nrm: Vec<[f32; 3]>,
    pub uv: Vec<[f32; 2]>,
    pub idx: Vec<[u32; 3]>,
}

/// Ring heights: hem, hem+step, ... while y < top (+1e-9)  (43 rings for the Raimu config).
pub fn ring_heights(hem: f64, top: f64, step: f64) -> Vec<f64> {
    let n = ((top - hem + 1e-9) / step).ceil() as usize;
    (0..n).map(|k| hem + k as f64 * step).collect()
}

pub fn loft(tris: &[[V3; 3]], cfg: &Config, hips_y: f64) -> R<Mesh> {
    let s = hips_y / cfg.hips_ref;
    let (hem, top, fade_top) = (cfg.hem * s, cfg.top * s, cfg.wave_fade_top * s);
    let ease_pts: Vec<[f64; 2]> = cfg.ease_profile.iter().map(|p| [p[0] * s, p[1]]).collect();
    let ease_at = |y: f64| interp(y, &ease_pts) * cfg.ease_scale;
    let ys = ring_heights(hem, top, cfg.ring_step);
    let (k, n) = (ys.len(), cfg.segments);
    let mut smooth = vec![vec![0.0; n]; k];
    let mut guard = vec![vec![0.0; n]; k];
    for (ri, &y) in ys.iter().enumerate() {
        let (sm, raw) = body_loop(tris, y, n, cfg.centre)?;
        for i in 0..n {
            smooth[ri][i] = sm[i] + ease_at(y);
            guard[ri][i] = raw[i] + ease_at(y);
        }
    }
    // window-3 smoothing along height (edge values replicated), then the lower guard
    let mut rad = vec![vec![0.0; n]; k];
    for ri in 0..k {
        for i in 0..n {
            let (a, b) = (smooth[ri.saturating_sub(1)][i], smooth[(ri + 1).min(k - 1)][i]);
            rad[ri][i] = ((a + smooth[ri][i] + b) / 3.0).max(guard[ri][i]);
        }
    }
    if cfg.front_ease > 0.0 {
        let (y0, y1) = (0.66 * s, 0.99 * s);
        for (ri, &y) in ys.iter().enumerate() {
            let band = ((y - y0) / 0.06).clamp(0.0, 1.0).min(((y1 - y) / 0.06).clamp(0.0, 1.0));
            for i in 0..n {
                let th = 2.0 * PI * i as f64 / n as f64;
                let d = th.min(2.0 * PI - th);
                rad[ri][i] += cfg.front_ease * (-0.5 * (d / 0.55).powi(2)).exp() * band;
            }
        }
    }
    let mut m = Mesh::default();
    for (ri, &y) in ys.iter().enumerate() {
        let fade = ((fade_top - y) / 0.075).clamp(0.0, 1.0);
        for i in 0..n {
            let th = 2.0 * PI * i as f64 / n as f64;
            let wave: f64 = cfg.wave.iter().map(|w| w[1] * (w[0] * th).sin()).sum::<f64>() * fade;
            m.pos.push([(th.sin() * rad[ri][i]) as f32, (y + wave) as f32, (cfg.centre[1] + th.cos() * rad[ri][i]) as f32]);
            m.uv.push([i as f32 / n as f32, ((y - hem) / (top - hem)) as f32]);
        }
    }
    // winding as generated (outward-facing after the assembler's winding flip)
    for ri in 0..k - 1 {
        for i in 0..n {
            let (a, b) = ((ri * n + i) as u32, (ri * n + (i + 1) % n) as u32);
            let (c, d) = (a + n as u32, b + n as u32);
            m.idx.push([a, c, b]);
            m.idx.push([b, c, d]);
        }
    }
    let mut acc = vec![[0f64; 3]; m.pos.len()];
    for t in &m.idx {
        let p = t.map(|i| m.pos[i as usize].map(|v| v as f64));
        let (e1, e2) = ([0, 1, 2].map(|a| p[1][a] - p[0][a]), [0, 1, 2].map(|a| p[2][a] - p[0][a]));
        let nn = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
        let l = (nn[0] * nn[0] + nn[1] * nn[1] + nn[2] * nn[2]).sqrt();
        if l > 0.0 {
            for &i in t {
                for a in 0..3 {
                    acc[i as usize][a] += nn[a] / l;
                }
            }
        }
    }
    m.nrm = acc.iter().map(|v| {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-12);
        [(v[0] / l) as f32, (v[1] / l) as f32, (v[2] / l) as f32]
    }).collect();
    Ok(m)
}

// ---------------------------------------------------------------- output

fn crc32(d: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in d {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

fn npy(descr: &str, shape: &[usize], data: &[u8]) -> Vec<u8> {
    let sh = if shape.len() == 1 { format!("({},)", shape[0]) } else { format!("({})", shape.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(", ")) };
    let mut h = format!("{{'descr': '{descr}', 'fortran_order': False, 'shape': {sh}, }}").into_bytes();
    while (10 + h.len() + 1) % 64 != 0 {
        h.push(b' ');
    }
    h.push(b'\n');
    let mut o = b"\x93NUMPY\x01\x00".to_vec();
    o.extend((h.len() as u16).to_le_bytes());
    o.extend(h);
    o.extend(data);
    o
}

/// Uncompressed .npz (a zip of .npy files) that `numpy.load` reads.
pub fn write_npz(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let (mut out, mut central) = (vec![], vec![]);
    for (name, data) in entries {
        let name = format!("{name}.npy");
        let (crc, off) = (crc32(data), out.len() as u32);
        let hdr = |sig: u32, central: bool| {
            let mut h = sig.to_le_bytes().to_vec();
            if central { h.extend(20u16.to_le_bytes()); }
            h.extend(20u16.to_le_bytes());
            h.extend([0u8, 0, 0, 0]); // flags, method (stored)
            h.extend([0u8, 0, 0x21, 0]); // dos time 0, date 1980-01-01
            h.extend(crc.to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.extend((name.len() as u16).to_le_bytes());
            h.extend(0u16.to_le_bytes()); // extra
            if central { h.extend([0u8; 10]); h.extend(off.to_le_bytes()); }
            h
        };
        out.extend(hdr(0x0403_4b50, false));
        out.extend(name.as_bytes());
        out.extend(data);
        central.extend(hdr(0x0201_4b50, true));
        central.extend(name.as_bytes());
    }
    let (cd_off, cd_len) = (out.len() as u32, central.len() as u32);
    out.extend(central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0u8; 4]);
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend(cd_len.to_le_bytes());
    out.extend(cd_off.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

fn f32b(v: impl Iterator<Item = f32>) -> Vec<u8> {
    v.flat_map(|x| x.to_le_bytes()).collect()
}

pub fn mesh_entries(prefix: &str, m: &Mesh) -> Vec<(String, Vec<u8>)> {
    vec![
        (format!("{prefix}_pos"), npy("<f4", &[m.pos.len(), 3], &f32b(m.pos.iter().flatten().copied()))),
        (format!("{prefix}_nrm"), npy("<f4", &[m.nrm.len(), 3], &f32b(m.nrm.iter().flatten().copied()))),
        (format!("{prefix}_uv"), npy("<f4", &[m.uv.len(), 2], &f32b(m.uv.iter().flatten().copied()))),
        (format!("{prefix}_idx"), npy("<i4", &[m.idx.len(), 3], &m.idx.iter().flatten().flat_map(|&i| (i as i32).to_le_bytes()).collect::<Vec<u8>>())),
    ]
}

/// Placeholder weave texture (canvas size, stripe/seam layout and RNG are NOT from the reference).
pub fn skirt_texture(w: u32, h: u32) -> image::RgbImage {
    let mut s = 11u64;
    image::RgbImage::from_fn(w, h, |x, y| {
        s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let noise = 1.0 + 0.07 * (((s >> 33) as f64 / (1u64 << 31) as f64) * 2.0 - 1.0);
        let v = 1.0 - y as f64 / h as f64; // v = 0 at the hem (bottom row)
        let mut k = noise;
        if (x as f64 / w as f64 * 64.0).fract() < 0.08 { k *= 0.88; } // vertical fold stripes
        if v > 0.965 { k *= 0.8; } // waist seam band
        if v < 0.012 { k *= 0.75; } // hem line
        let c = |b: f64| (b * k).round().clamp(0.0, 255.0) as u8;
        image::Rgb([c(38.0), c(36.0), c(46.0)])
    })
}

#[derive(Debug)]
pub struct Output {
    pub mesh: Mesh,
    pub spec: Value,
}

pub fn run(base: &Glb, cfg: &Config, out_dir: &std::path::Path) -> R<Output> {
    let skin = base.find_prim(&cfg.skin_sub).ok_or(format!("no primitive with material containing '{}'", cfg.skin_sub))?;
    let sp = SkinnedPrim::load(base, &skin)?;
    let tris: Vec<[V3; 3]> = sp.tris.iter().map(|t| t.map(|i| sp.pos[i])).collect();
    let scene = base.scene();
    let hips = scene.node_by_name("J_Bip_C_Hips").ok_or("node J_Bip_C_Hips not found")?;
    let hips_y = scene.world(&[])[hips][1][3];
    let mesh = loft(&tris, cfg, hips_y)?;
    std::fs::create_dir_all(out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let w = |name: &str, bytes: Vec<u8>| std::fs::write(out_dir.join(name), bytes).map_err(|e| format!("{name}: {e}"));
    w("geom.npz", write_npz(&mesh_entries("skirt", &mesh)))?;
    skirt_texture(1024, 1024).save(out_dir.join("skirt-tex.png")).map_err(|e| e.to_string())?;
    let spec = json!({"hide_prims": cfg.hide_prims, "items": [
        {"name": "skirt", "npz": "geom.npz", "prefix": "skirt", "texture_png": "skirt-tex.png",
         "template_material": cfg.template_material, "flip_winding": true}]});
    w("spec.json", serde_json::to_vec_pretty(&spec).unwrap())?;
    Ok(Output { mesh, spec })
}
