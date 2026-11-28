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
    /// Belt bottom/top heights (reference constants `BELT_Y0`/`BELT_Y1`, Raimu-scale absolute values).
    /// `None` (config `"belt": false`) skips the belt and buckle.
    pub belt_y: Option<[f64; 2]>,
    /// Belt polar loop: `false` (default) reproduces the reference's float32 angle math (numpy 1.26, SIMD
    /// `arctan2`), `true` computes angles/radii/bins in float64 (deterministic, machine independent).
    pub polar_f64: bool,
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
            polar_f64: v.get("polar_f64").and_then(|b| b.as_bool()).unwrap_or(false),
            belt_y: if v.get("belt").and_then(|b| b.as_bool()) == Some(false) {
                None
            } else {
                Some([opt("belt_y0", 0.918)?, opt("belt_y1", 0.962)?])
            },
        })
    }
}

fn median(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    if n % 2 == 1 { s[n / 2] } else { 0.5 * (s[n / 2 - 1] + s[n / 2]) }
}

/// Angle bin of the direction (dx, dz): theta = atan2(dx, dz) in [0, 2pi), bin = floor(theta / 2pi * n) mod n.
/// A theta that rounds to exactly 2pi (tiny negative dx) wraps to bin 0 (reference: `astype(int) % n`).
pub fn angle_bin(dx: f64, dz: f64, n: usize) -> usize {
    let th = dx.atan2(dz).rem_euclid(2.0 * PI);
    ((th / (2.0 * PI) * n as f64) as usize) % n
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
                let b = angle_bin(dx, dz, segs);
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
    let smooth = smooth_contour(&raw);
    Ok((smooth, raw))
}

/// Circular median over the 9 bins i-9..i-1 (the reference prepends the last 9 values and takes [i, i+9),
/// so the window trails bin i), then a centred circular moving average of 5.
pub fn smooth_contour(raw: &[f64]) -> Vec<f64> {
    let n = raw.len();
    let med9: Vec<f64> = (0..n).map(|i| median(&(0..9).map(|k| raw[(i + n + k - 9) % n]).collect::<Vec<_>>())).collect();
    (0..n).map(|i| (0..5).map(|k| med9[(i + n + k - 2) % n]).sum::<f64>() / 5.0).collect()
}

/// Window-3 average along height; at the ends the window shrinks (no replication).
pub fn smooth_height(rows: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let k = rows.len();
    (0..k)
        .map(|r| {
            let (lo, hi) = (r.saturating_sub(1), (r + 1).min(k - 1));
            (0..rows[r].len()).map(|i| (lo..=hi).map(|q| rows[q][i]).sum::<f64>() / (hi - lo + 1) as f64).collect()
        })
        .collect()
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

#[derive(Default, Debug, Clone)]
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
    let ys = ring_heights(cfg.hem * s, cfg.top * s, cfg.ring_step);
    let loops = ys.iter().map(|&y| body_loop(tris, y, cfg.segments, cfg.centre)).collect::<R<Vec<_>>>()?;
    loft_from_loops(&loops, &ys, cfg, s)
}

/// Everything after the contour extraction: `loops[k]` = (smoothed, raw) at height `ys[k]`; `s` = hips scale.
pub fn loft_from_loops(loops: &[(Vec<f64>, Vec<f64>)], ys: &[f64], cfg: &Config, s: f64) -> R<Mesh> {
    let (hem, top, fade_top) = (cfg.hem * s, cfg.top * s, cfg.wave_fade_top * s);
    let ease_pts: Vec<[f64; 2]> = cfg.ease_profile.iter().map(|p| [p[0] * s, p[1]]).collect();
    let ease_at = |y: f64| interp(y, &ease_pts) * cfg.ease_scale;
    let (k, n) = (ys.len(), cfg.segments);
    let mut smooth = vec![vec![0.0; n]; k];
    let mut guard = vec![vec![0.0; n]; k];
    for (ri, &y) in ys.iter().enumerate() {
        let (sm, raw) = &loops[ri];
        for i in 0..n {
            smooth[ri][i] = sm[i] + ease_at(y);
            guard[ri][i] = raw[i] + ease_at(y);
        }
    }
    let sm = smooth_height(&smooth);
    let mut rad = vec![vec![0.0; n]; k];
    for ri in 0..k {
        for i in 0..n {
            rad[ri][i] = sm[ri][i].max(guard[ri][i]);
        }
    }
    if cfg.front_ease > 0.0 {
        let (y0, y1) = (0.66, 0.99); // not scaled by hips (reference behaviour)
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
        // area-weighted: the un-normalized cross products are accumulated (reference behaviour)
        for &i in t {
            for a in 0..3 {
                acc[i as usize][a] += nn[a];
            }
        }
    }
    m.nrm = acc.iter().map(|v| {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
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
        (format!("{prefix}_idx"), npy("<u4", &[m.idx.len() * 3], &m.idx.iter().flatten().flat_map(|i| i.to_le_bytes()).collect::<Vec<u8>>())),
    ]
}

/// Skirt texture, 1024x1024: base (38,36,46), blurred +-7% noise, sinusoidal folds (stronger toward the hem),
/// a waist seam band on the top 14 rows, a hem line on the bottom 10 rows and short ticks every 128 px under
/// the seam. Follows the reference's described layout; pixel-exactness is not required (spec §6).
/// Polar loop of the skirt mesh at height `y`: exact port of the reference `_slice_points` + `_polar_loop`,
/// including numpy 1.26 precision: the plane test and `s` are float64 (python float minus a float32 scalar),
/// `s` is rounded to float32 for `a + s*(b-a)`, and the crossing, angle, radius and bin computations all stay
/// float32 (a float32 array combined with a float64 scalar keeps float32). The crossings of the 5 planes
/// y-4mm..y+4mm are pooled; per angle bin (`(theta / 2pi * n) as int % n`) the maximum radius below 0.165 is kept;
/// empty bins are interpolated along the circumference; the circular kernel [1,2,3,2,1]/9 is applied.
/// Returns (angles, radii).
pub fn polar_bins(pos: &[[f32; 3]], idx: &[[u32; 3]], y: f64, n: usize, centre: [f64; 2], f64_angles: bool) -> Vec<f64> {
    const TAU32: f32 = std::f32::consts::TAU;
    let (c0, c1) = (centre[0] as f32, centre[1] as f32);
    let mut r = vec![f64::NAN; n];
    for dy in [-0.004, -0.002, 0.0, 0.002, 0.004] {
        let yy = y + dy;
        for t in idx {
            let p = t.map(|i| pos[i as usize]);
            for k in 0..3 {
                let (a, b) = (p[k], p[(k + 1) % 3]);
                if (a[1] as f64 - yy) * (b[1] as f64 - yy) < 0.0 {
                    let s = ((yy - a[1] as f64) / (b[1] - a[1]) as f64) as f32;
                    let pt = [0, 1, 2].map(|c| a[c] + s * (b[c] - a[c]));
                    let (bin, rr64, ok) = if f64_angles {
                        // deterministic variant: angle, radius and bin in float64 from the float32 crossing
                        let (dx, dz) = (pt[0] as f64 - centre[0], pt[2] as f64 - centre[1]);
                        let th = dx.atan2(dz).rem_euclid(2.0 * PI);
                        let rr = dx.hypot(dz);
                        (((th / (2.0 * PI) * n as f64) as usize) % n, rr, rr < 0.165)
                    } else {
                        let (dx, dz) = (pt[0] - c0, pt[2] - c1);
                        let th = dx.atan2(dz).rem_euclid(TAU32);
                        let rr = dx.hypot(dz);
                        (((th / TAU32 * n as f32) as usize) % n, rr as f64, rr < 0.165f32)
                    };
                    if ok && !(r[bin] >= rr64) {
                        r[bin] = rr64; // NaN or smaller: keep the maximum
                    }
                }
            }
        }
    }
    r
}

/// See `polar_bins`; then gap interpolation and the [1,2,3,2,1]/9 smoothing.
pub fn polar_loop(pos: &[[f32; 3]], idx: &[[u32; 3]], y: f64, n: usize, centre: [f64; 2], f64_angles: bool) -> R<(Vec<f64>, Vec<f64>)> {
    let mut r = polar_bins(pos, idx, y, n, centre, f64_angles);
    let valid: Vec<bool> = r.iter().map(|v| !v.is_nan()).collect();
    if valid.iter().filter(|&&v| v).count() <= n / 2 {
        return Err("polar loop: too few covered bins".into());
    }
    let known = r.clone();
    for i in 0..n {
        if valid[i] {
            continue;
        }
        let prev = (1..n).find(|d| valid[(i + n - d) % n]).unwrap();
        let next = (1..n).find(|d| valid[(i + d) % n]).unwrap();
        let (a, b) = (known[(i + n - prev) % n], known[(i + next) % n]);
        r[i] = a + (b - a) * prev as f64 / (prev + next) as f64;
    }
    let k = [1.0 / 9.0, 2.0 / 9.0, 3.0 / 9.0, 2.0 / 9.0, 1.0 / 9.0];
    let sm = (0..n).map(|i| (0..5).map(|j| k[j] * r[(i + n + j - 2) % n]).sum::<f64>()).collect();
    let step = 2.0 * PI / n as f64;
    Ok(((0..n).map(|i| i as f64 * step).collect(), sm))
}

/// Belt swept along the skirt's waist loops (port of `belt4_geometry`). `loop_at(y)` -> (thetas, radii).
/// Returns the mesh and `front_outer` (z for the buckle).
pub fn belt_geometry(loop_at: &dyn Fn(f64) -> R<(Vec<f64>, Vec<f64>)>, y: [f64; 2], cz: f64, n: usize) -> R<(Mesh, f64)> {
    let rows = [(0.0015, y[0]), (0.0055, y[0]), (0.0060, 0.940), (0.0055, y[1]), (0.0015, y[1])];
    let vs = [0.0, 0.20, 0.5, 0.80, 1.0];
    let mut m = Mesh::default();
    let mut pos64: Vec<[f64; 3]> = vec![];
    let mut r940 = 0.0;
    for ((off, yy), v) in rows.iter().zip(vs) {
        let (thetas, r) = loop_at(*yy)?;
        if *yy == 0.940 {
            r940 = r[0];
        }
        for i in 0..n {
            let rr = r[i] + off;
            pos64.push([thetas[i].sin() * rr, *yy, cz + thetas[i].cos() * rr]);
            m.uv.push([i as f32 / n as f32, v as f32]);
        }
    }
    if r940 == 0.0 {
        r940 = loop_at(0.940)?.1[0];
    }
    for ri in 0..rows.len() - 1 {
        for i in 0..n {
            let j = (i + 1) % n;
            let (a, b, c, e) = ((ri * n + i) as u32, (ri * n + j) as u32, ((ri + 1) * n + i) as u32, ((ri + 1) * n + j) as u32);
            m.idx.push([a, c, b]);
            m.idx.push([b, c, e]);
        }
    }
    // area-weighted vertex normals (np.cross sums), normalized
    let mut acc = vec![[0f64; 3]; pos64.len()];
    for t in &m.idx {
        let p = t.map(|i| pos64[i as usize]);
        let (e1, e2) = ([0, 1, 2].map(|a| p[1][a] - p[0][a]), [0, 1, 2].map(|a| p[2][a] - p[0][a]));
        let f = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
        for &i in t {
            for a in 0..3 {
                acc[i as usize][a] += f[a];
            }
        }
    }
    m.nrm = acc.iter().map(|v| {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
        [(v[0] / l) as f32, (v[1] / l) as f32, (v[2] / l) as f32]
    }).collect();
    m.pos = pos64.iter().map(|p| [p[0] as f32, p[1] as f32, p[2] as f32]).collect();
    Ok((m, cz + r940 + 0.006))
}

/// Star prism at the belt front (port of `buckle4_geometry`).
pub fn buckle_geometry(front_outer: f64) -> Mesh {
    let z1 = front_outer + 0.0015;
    let z0 = z1 - 0.006;
    let (r_out, r_in) = (0.030, 0.0135);
    let poly: Vec<[f64; 2]> = (0..10)
        .map(|k| {
            let ang = PI / 2.0 + k as f64 * PI / 5.0;
            let rad = if k % 2 == 0 { r_out } else { r_in };
            [rad * ang.cos(), rad * ang.sin()]
        })
        .collect();
    let cy = 0.940;
    let mut m = Mesh::default();
    let add = |m: &mut Mesh, v: [f64; 3], n: [f64; 3], uv: [f64; 2]| -> u32 {
        m.pos.push(v.map(|x| x as f32));
        m.nrm.push(n.map(|x| x as f32));
        m.uv.push(uv.map(|x| x as f32));
        m.pos.len() as u32 - 1
    };
    let uv_of = |p: [f64; 2]| [p[0] / (2.0 * r_out) + 0.5, p[1] / (2.0 * r_out) + 0.5];
    let cf = add(&mut m, [0.0, cy, z1], [0.0, 0.0, 1.0], [0.5, 0.5]);
    let front: Vec<u32> = poly.iter().map(|p| add(&mut m, [p[0], cy + p[1], z1], [0.0, 0.0, 1.0], uv_of(*p))).collect();
    for k in 0..10 {
        m.idx.push([cf, front[k], front[(k + 1) % 10]]);
    }
    let cb = add(&mut m, [0.0, cy, z0], [0.0, 0.0, -1.0], [0.5, 0.5]);
    let back: Vec<u32> = poly.iter().map(|p| add(&mut m, [p[0], cy + p[1], z0], [0.0, 0.0, -1.0], uv_of(*p))).collect();
    for k in 0..10 {
        m.idx.push([cb, back[(k + 1) % 10], back[k]]);
    }
    for k in 0..10 {
        let (a2, b2) = (poly[k], poly[(k + 1) % 10]);
        let e = [b2[0] - a2[0], b2[1] - a2[1]];
        let l = e[0].hypot(e[1]);
        let nrm = [e[1] / l, -e[0] / l, 0.0];
        let i0 = add(&mut m, [a2[0], cy + a2[1], z0], nrm, [0.02, 0.02]);
        let i1 = add(&mut m, [b2[0], cy + b2[1], z0], nrm, [0.02, 0.02]);
        let i2 = add(&mut m, [b2[0], cy + b2[1], z1], nrm, [0.02, 0.02]);
        let i3 = add(&mut m, [a2[0], cy + a2[1], z1], nrm, [0.02, 0.02]);
        m.idx.push([i0, i1, i2]);
        m.idx.push([i0, i2, i3]);
    }
    m
}

fn gauss_rng(seed: u64) -> impl FnMut() -> f64 {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        ((s >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    };
    move || (-2.0 * next().ln()).sqrt() * (2.0 * PI * next()).cos()
}

fn blur(src: &[f64], w: usize, h: usize, sigma: f64) -> Vec<f64> {
    let rad = (sigma * 3.0).ceil() as i32;
    let k: Vec<f64> = (-rad..=rad).map(|d| (-(d * d) as f64 / (2.0 * sigma * sigma)).exp()).collect();
    let ks: f64 = k.iter().sum();
    let mut cur = src.to_vec();
    for horizontal in [true, false] {
        let from = cur.clone();
        for y in 0..h {
            for x in 0..w {
                let mut a = 0.0;
                for (j, wt) in k.iter().enumerate() {
                    let d = j as i32 - rad;
                    let (xx, yy) = if horizontal { ((x as i32 + d).clamp(0, w as i32 - 1) as usize, y) } else { (x, (y as i32 + d).clamp(0, h as i32 - 1) as usize) };
                    a += wt * from[yy * w + xx];
                }
                cur[y * w + x] = a / ks;
            }
        }
    }
    cur
}

/// Belt texture 1024x256 (port of `belt_texture`; noise comes from a different RNG, so pixels differ).
pub fn belt_texture() -> image::RgbaImage {
    let (w, h) = (1024usize, 256usize);
    let mut g = gauss_rng(7);
    let n: Vec<f64> = (0..w * h).map(|_| g()).collect();
    let (mn, mx) = n.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, &v| (a.0.min(v), a.1.max(v)));
    let q: Vec<f64> = n.iter().map(|v| ((v - mn) / (mx - mn) * 255.0) as u8 as f64).collect();
    let noise: Vec<f64> = blur(&q, w, h, 1.1).iter().map(|v| v / 255.0).collect();
    let mut img = image::RgbaImage::from_fn(w as u32, h as u32, |x, y| {
        let yy = if h > 1 { y as f64 / (h - 1) as f64 } else { 0.0 };
        let mut prof = 0.86 + 0.14 * ((yy - 0.06) / 0.88).clamp(0.0, 1.0).mul_add(PI, 0.0).sin().powf(0.7);
        if yy < 0.20 { prof = 0.78 + 0.4 * yy; }
        if yy > 0.80 { prof = 0.78 + 0.4 * (1.0 - yy); }
        let grain = 1.0 + (noise[y as usize * w + x as usize] - 0.5) * 0.10;
        let c = |b: f64| (b * grain * prof).clamp(0.0, 255.0) as u8;
        image::Rgba([c(217.0), c(50.0), c(113.0), 255])
    });
    fn rect(img: &mut image::RgbaImage, x0: f64, y0: f64, x1: f64, y1: f64, c: [u8; 3]) {
        let (w, h) = (img.width() as f64, img.height() as f64);
        for y in (y0.floor().max(0.0) as u32)..=(y1.ceil().min(h - 1.0) as u32) {
            for x in (x0.floor().max(0.0) as u32)..=(x1.ceil().min(w - 1.0) as u32) {
                img.put_pixel(x, y, image::Rgba([c[0], c[1], c[2], 255]));
            }
        }
    }
    for vline in [0.27, 0.73] {
        let y0 = vline * h as f64;
        let mut x0 = 4.0;
        while x0 < w as f64 - 8.0 {
            rect(&mut img, x0, y0 - 1.0, x0 + 8.0, y0 + 1.0, [246, 214, 226]); // dashes, width 3
            x0 += 16.0;
        }
    }
    for u in [0.56, 0.60, 0.64, 0.68, 0.72] {
        let (cx, cy) = (u * w as f64, 0.5 * h as f64);
        for y in (cy as i32 - 5)..=(cy as i32 + 5) {
            for x in (cx as i32 - 5)..=(cx as i32 + 5) {
                let d = ((x as f64 - cx).powi(2) + (y as f64 - cy).powi(2)).sqrt();
                if d <= 5.0 {
                    img.put_pixel(x as u32, y as u32, image::Rgba(if d > 3.0 { [240, 170, 195, 255] } else { [110, 12, 42, 255] }));
                }
            }
        }
    }
    let (kx0, kx1, ky0, ky1) = (0.055 * w as f64, 0.078 * w as f64, 0.16 * h as f64, 0.84 * h as f64);
    rect(&mut img, kx0, ky0, kx1, ky1, [196, 42, 100]);
    rect(&mut img, kx0 - 1.0, ky0, kx0 + 1.0, ky1, [150, 26, 72]);
    rect(&mut img, kx1 - 1.0, ky0, kx1 + 1.0, ky1, [150, 26, 72]);
    img
}

/// Buckle texture 256x256 (port of `buckle_texture`), stars filled with the Pillow polygon rasterizer.
pub fn buckle_texture() -> image::RgbaImage {
    let w = 256usize;
    let mut img = image::RgbaImage::from_pixel(w as u32, w as u32, image::Rgba([198, 203, 212, 255]));
    let c = w as f64 / 2.0;
    let mut star = |scale: f64, col: [u8; 3]| {
        let pts: Vec<[f64; 2]> = (0..10)
            .map(|k| {
                let ang = PI / 2.0 + k as f64 * PI / 5.0;
                let rad = (if k % 2 == 0 { 0.46 * w as f64 } else { 0.207 * w as f64 }) * scale;
                [c + rad * ang.cos(), c + rad * ang.sin()]
            })
            .collect();
        let mut m = crate::meshfit::Mask::new(w, w);
        for k in 0..10 {
            crate::meshfit::fill_tri(&mut m, [[c, c], pts[k], pts[(k + 1) % 10]]);
        }
        for (i, v) in m.d.iter().enumerate() {
            if *v != 0 {
                img.put_pixel((i % w) as u32, (i / w) as u32, image::Rgba([col[0], col[1], col[2], 255]));
            }
        }
    };
    star(1.0, [188, 193, 203]);
    star(0.80, [226, 230, 237]);
    star(0.55, [236, 239, 244]);
    // highlight ellipse [cx-26, cy+6, cx+10, cy+34]
    let (ex, ey, rx, ry) = (c - 8.0, c + 20.0, 18.0, 14.0);
    for y in 0..w {
        for x in 0..w {
            if ((x as f64 - ex) / rx).powi(2) + ((y as f64 - ey) / ry).powi(2) <= 1.0 {
                img.put_pixel(x as u32, y as u32, image::Rgba([248, 250, 252, 255]));
            }
        }
    }
    img
}

pub fn skirt_texture() -> image::RgbImage {
    const N: usize = 1024;
    let mut s = 11u64;
    let mut noise: Vec<f64> = (0..N * N)
        .map(|_| {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((s >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0
        })
        .collect();
    // separable gaussian blur, sigma 1.2 (radius 4), edges clamped
    let k: Vec<f64> = (-4i32..=4).map(|d| (-(d * d) as f64 / (2.0 * 1.2 * 1.2)).exp()).collect();
    let ks: f64 = k.iter().sum();
    for horizontal in [true, false] {
        let src = noise.clone();
        for y in 0..N {
            for x in 0..N {
                let mut a = 0.0;
                for (j, w) in k.iter().enumerate() {
                    let d = j as i32 - 4;
                    let (xx, yy) = if horizontal { ((x as i32 + d).clamp(0, N as i32 - 1) as usize, y) } else { (x, (y as i32 + d).clamp(0, N as i32 - 1) as usize) };
                    a += w * src[yy * N + xx];
                }
                noise[y * N + x] = a / ks;
            }
        }
    }
    let tau = 2.0 * std::f64::consts::PI;
    image::RgbImage::from_fn(N as u32, N as u32, |x, y| {
        let (u, v) = (x as f64 / N as f64, y as f64 / N as f64); // v: 0 at the waist (top row) .. 1 at the hem
        let fold = 0.7 * (tau * 14.0 * u + 0.6 * (tau * 3.0 * u).sin()).sin() + 0.3 * (tau * 3.0 * u).sin();
        let k = 1.0 + 0.07 * noise[y as usize * N + x as usize] + (0.05 + 0.10 * v) * fold * 0.5;
        let mut c = [38.0 * k, 36.0 * k, 46.0 * k];
        let (yy, xx) = (y as usize, x as usize);
        if yy < 14 {
            c = [24.0, 23.0, 30.0];
        } else if yy >= N - 10 {
            c = [28.0, 27.0, 35.0];
        } else if (18..60).contains(&yy) && xx % 128 < 2 {
            c = [52.0, 50.0, 62.0];
        }
        image::Rgb(c.map(|v| v.round().clamp(0.0, 255.0) as u8))
    })
}

#[derive(Debug)]
pub struct Output {
    pub mesh: Mesh,
    pub belt: Option<Mesh>,
    pub buckle: Option<Mesh>,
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
    let one = || npy("<f4", &[4], &f32b([1f32; 4].into_iter()));
    let mut entries = mesh_entries("skirt", &mesh);
    entries.push(("skirt_base".into(), one()));
    skirt_texture().save(out_dir.join("skirt-tex.png")).map_err(|e| e.to_string())?;
    let abs = out_dir.canonicalize().map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let path = |f: &str| abs.join(f).to_string_lossy().into_owned();
    let item = |name: &str, flip: bool| json!({"name": name, "npz": path("geom.npz"), "prefix": name, "texture_png": path(&format!("{name}-tex.png")),
         "template_material": cfg.template_material, "flip_winding": flip});
    let mut items = vec![item("skirt", true)];
    let (mut belt_out, mut buckle_out) = (None, None);
    if let Some(by) = cfg.belt_y {
        // belt/buckle heights are absolute Raimu-scale values: build on the skirt with y / SY, scale y back by SY
        let sy = hips_y / cfg.hips_ref;
        let mut unit = mesh.clone();
        for p in unit.pos.iter_mut() {
            p[1] /= sy as f32; // float32 array / python float stays float32
        }
        let loop_at = |y: f64| polar_loop(&unit.pos, &unit.idx, y, cfg.segments, [cfg.centre[0], cfg.centre[1]], cfg.polar_f64);
        let (mut belt, front_outer) = belt_geometry(&loop_at, by, cfg.centre[1], cfg.segments)?;
        let mut buckle = buckle_geometry(front_outer);
        for m in [&mut belt, &mut buckle] {
            for p in m.pos.iter_mut() {
                p[1] *= sy as f32;
            }
        }
        belt_out = Some(belt.clone());
        buckle_out = Some(buckle.clone());
        entries.extend(mesh_entries("belt", &belt));
        entries.push(("belt_base".into(), one()));
        entries.extend(mesh_entries("buckle", &buckle));
        entries.push(("buckle_base".into(), one()));
        belt_texture().save(out_dir.join("belt-tex.png")).map_err(|e| e.to_string())?;
        buckle_texture().save(out_dir.join("buckle-tex.png")).map_err(|e| e.to_string())?;
        items.push(item("belt", true));
        items.push(item("buckle", false));
    }
    w("geom.npz", write_npz(&entries))?;
    let spec = json!({"hide_prims": cfg.hide_prims, "items": items});
    w("spec.json", serde_json::to_vec_pretty(&spec).unwrap())?;
    Ok(Output { mesh, belt: belt_out, buckle: buckle_out, spec })
}
