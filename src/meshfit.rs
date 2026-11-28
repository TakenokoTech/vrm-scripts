//! Batch candidate evaluation: vertex ops on a hair prim, flat 3-view render, silhouette IoU scoring.
use crate::glb::{Glb, PrimRef, SkinnedPrim};
use crate::math::V3;
use rayon::prelude::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

type R<T> = Result<T, String>;
const VIEWS: [&str; 3] = ["front", "side", "back"];
const BACK_CANVAS: usize = 460;
const BACK_H: usize = 420;

// ---------------------------------------------------------------- config

pub struct Config {
    prefix: String,
    tail_mask: PathBuf,
    w: usize,
    h: usize,
    cx: f64,
    cy: f64,
    scale: f64,
    centre_y: f64,
    bg: [u8; 3],
    fill: [u8; 3],
    pivot_y: f64,
    pivot_z: f64,
    sheets: [PathBuf; 3],
    eyes_model: [[f64; 2]; 2],
    eyes_sheet: [[f64; 2]; 2],
    chin_front: f64,
    side_model_eye: [f64; 2],
    side_model_chin: [f64; 2],
    side_sheet_eye: [f64; 2],
    side_sheet_chin: [f64; 2],
    back_sheet: [f64; 2],
    back_model: [f64; 2],
}

fn num(v: &Value, what: &str) -> R<f64> {
    v.as_f64().ok_or(format!("config: '{what}' must be a number"))
}
fn nums<const N: usize>(v: &Value, what: &str) -> R<[f64; N]> {
    let a = v.as_array().filter(|a| a.len() == N).ok_or(format!("config: '{what}' must be an array of {N} numbers"))?;
    let mut o = [0.0; N];
    for (i, x) in a.iter().enumerate() {
        o[i] = num(x, what)?;
    }
    Ok(o)
}
fn pair2(v: &Value, what: &str) -> R<[[f64; 2]; 2]> {
    let a = v.as_array().filter(|a| a.len() == 2).ok_or(format!("config: '{what}' must be 2 points"))?;
    Ok([nums::<2>(&a[0], what)?, nums::<2>(&a[1], what)?])
}
fn rgb(v: &Value, what: &str) -> R<[u8; 3]> {
    let a = nums::<3>(v, what)?;
    Ok(a.map(|x| x.clamp(0.0, 255.0) as u8))
}
fn text<'a>(v: &'a Value, what: &str) -> R<&'a str> {
    v.as_str().ok_or(format!("config: '{what}' must be a string"))
}

/// Relative paths resolve against the config file's directory, falling back to the working directory.
fn resolve(dir: &Path, p: &str) -> PathBuf {
    let c = dir.join(p);
    if Path::new(p).is_absolute() || c.exists() || !Path::new(p).exists() { c } else { PathBuf::from(p) }
}

impl Config {
    pub fn parse(v: &Value, dir: &Path) -> R<Config> {
        let c = &v["canvas"];
        let sh = &v["sheets"];
        let ec = &v["eye_chin_side"];
        let eyes = &v["eyes_front"];
        Ok(Config {
            prefix: text(&v["hair_mesh_prefix"], "hair_mesh_prefix")?.to_string(),
            tail_mask: resolve(dir, text(&v["tail_mask"], "tail_mask")?),
            w: num(&c["w"], "canvas.w")? as usize,
            h: num(&c["h"], "canvas.h")? as usize,
            cx: num(&c["cx"], "canvas.cx")?,
            cy: num(&c["cy"], "canvas.cy")?,
            scale: num(&c["scale"], "canvas.scale")?,
            centre_y: num(&c["centre_y"], "canvas.centre_y")?,
            bg: rgb(&v["bg"], "bg")?,
            fill: rgb(&v["fill"], "fill")?,
            pivot_y: num(&v["pivot"]["y"], "pivot.y")?,
            pivot_z: num(&v["pivot"]["z"], "pivot.z")?,
            sheets: VIEWS.map(|n| resolve(dir, sh[n].as_str().unwrap_or(""))),
            eyes_model: pair2(&eyes["model"], "eyes_front.model")?,
            eyes_sheet: pair2(&eyes["sheet"], "eyes_front.sheet")?,
            chin_front: num(&v["chin_front_sheet"], "chin_front_sheet")?,
            side_model_eye: nums(&ec["model_eye"], "eye_chin_side.model_eye")?,
            side_model_chin: nums(&ec["model_chin"], "eye_chin_side.model_chin")?,
            side_sheet_eye: nums(&ec["sheet_eye"], "eye_chin_side.sheet_eye")?,
            side_sheet_chin: nums(&ec["sheet_chin"], "eye_chin_side.sheet_chin")?,
            back_sheet: nums(&v["frame_back"]["sheet"], "frame_back.sheet")?,
            back_model: nums(&v["frame_back"]["model"], "frame_back.model")?,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub name: String,
    pub pitch: f64,
    pub mirror: bool,
    pub widen: f64,
    pub lengthen: f64,
}

pub fn parse_candidates(v: &Value) -> R<Vec<Candidate>> {
    v.as_array()
        .ok_or("candidates.json must be an array")?
        .iter()
        .map(|c| {
            Ok(Candidate {
                name: c["name"].as_str().ok_or("candidate.name is required")?.to_string(),
                pitch: c.get("pitch").map_or(Ok(0.0), |x| num(x, "pitch"))?,
                mirror: c.get("mirror").and_then(|x| x.as_bool()).unwrap_or(false),
                widen: c.get("widen").map_or(Ok(1.0), |x| num(x, "widen"))?,
                lengthen: c.get("lengthen").map_or(Ok(1.0), |x| num(x, "lengthen"))?,
            })
        })
        .collect()
}

// ---------------------------------------------------------------- tail mask

/// Reads a boolean-ish vector from .npy (any 1/2/4/8-byte int/float/bool dtype, little endian)
/// or from a whitespace-separated text matrix of 0/1 (flattened).
pub fn parse_mask_file(d: &[u8]) -> R<Vec<bool>> {
    if !d.starts_with(b"\x93NUMPY") {
        let s = std::str::from_utf8(d).map_err(|_| "tail mask: neither .npy nor UTF-8 text")?;
        return s
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|t| !t.is_empty())
            .map(|t| t.parse::<f64>().map(|x| x != 0.0).map_err(|_| format!("tail mask: bad token '{t}'")))
            .collect();
    }
    let major = *d.get(6).ok_or("npy: truncated")?;
    let (hl, start) = if major == 1 { (u16::from_le_bytes([d[8], d[9]]) as usize, 10) } else { (u32::from_le_bytes([d[8], d[9], d[10], d[11]]) as usize, 12) };
    let hdr = std::str::from_utf8(d.get(start..start + hl).ok_or("npy: truncated header")?).map_err(|_| "npy: bad header")?;
    let descr = hdr.split("'descr'").nth(1).and_then(|s| s.split('\'').nth(1)).ok_or("npy: no descr")?;
    if hdr.contains("'fortran_order': True") && hdr.split("'shape'").nth(1).map_or(false, |s| s.split(')').next().unwrap_or("").matches(',').count() > 1) {
        return Err("npy: fortran-order matrices are unsupported".into());
    }
    let shape = hdr.split("'shape'").nth(1).and_then(|s| s.split('(').nth(1)).and_then(|s| s.split(')').next()).ok_or("npy: no shape")?;
    let n: usize = shape.split(',').filter_map(|t| t.trim().parse::<usize>().ok()).product();
    let (kind, size) = (descr.trim_start_matches(['<', '|', '=']).chars().next().unwrap_or('?'), descr.trim_start_matches(['<', '|', '=']).get(1..).and_then(|s| s.parse::<usize>().ok()).unwrap_or(0));
    if descr.starts_with('>') || size == 0 {
        return Err(format!("npy: unsupported dtype {descr}"));
    }
    let body = d.get(start + hl..start + hl + n * size).ok_or("npy: data shorter than shape")?;
    Ok(body
        .chunks(size)
        .map(|c| match (kind, size) {
            ('f', 4) => f32::from_le_bytes([c[0], c[1], c[2], c[3]]) != 0.0,
            ('f', 8) => f64::from_le_bytes(c.try_into().unwrap()) != 0.0,
            _ => c.iter().any(|&b| b != 0),
        })
        .collect())
}

// ---------------------------------------------------------------- hair ops

pub struct HairData {
    pub pos: Vec<V3>,
    pub tail: Vec<bool>,
    /// Non-tail components (tail fraction <= 0.5), each sorted by vertex index.
    pub comps: Vec<Vec<usize>>,
}

fn find(p: &mut [usize], mut i: usize) -> usize {
    while p[i] != i {
        p[i] = p[p[i]];
        i = p[i];
    }
    i
}

impl HairData {
    pub fn new(pos: Vec<V3>, tris: &[[usize; 3]], tail: Vec<bool>) -> HairData {
        let n = pos.len();
        let mut p: Vec<usize> = (0..n).collect();
        for t in tris {
            for k in [1, 2] {
                let (a, b) = (find(&mut p, t[0]), find(&mut p, t[k]));
                if a != b {
                    p[a.max(b)] = a.min(b);
                }
            }
        }
        let mut groups: std::collections::BTreeMap<usize, Vec<usize>> = Default::default();
        for i in 0..n {
            let r = find(&mut p, i);
            groups.entry(r).or_default().push(i);
        }
        let comps = groups.into_values().filter(|g| g.iter().filter(|&&i| tail[i]).count() as f64 / g.len() as f64 <= 0.5).collect();
        HairData { pos, tail, comps }
    }

    pub fn apply(&self, c: &Candidate, pivot_y: f64, pivot_z: f64) -> Vec<V3> {
        let mut p = self.pos.clone();
        if c.pitch != 0.0 {
            let (s, co) = c.pitch.to_radians().sin_cos();
            for (v, _) in p.iter_mut().zip(&self.tail).filter(|(_, &t)| t) {
                let (dy, dz) = (v[1] - pivot_y, v[2] - pivot_z);
                v[1] = pivot_y + co * dy - s * dz;
                v[2] = pivot_z + s * dy + co * dz;
            }
        }
        if c.mirror {
            for (v, _) in p.iter_mut().zip(&self.tail).filter(|(_, &t)| t) {
                v[0] = -v[0];
            }
        }
        for comp in &self.comps {
            if c.widen != 1.0 {
                let rx = p[comp[0]][0];
                for &i in comp {
                    p[i][0] += rx * (c.widen - 1.0);
                }
            }
            if c.lengthen != 1.0 {
                let n = comp.len() as f64;
                let mean_z = comp.iter().map(|&i| p[i][2]).sum::<f64>() / n;
                let mean_ax = comp.iter().map(|&i| p[i][0].abs()).sum::<f64>() / n;
                let ytop = comp.iter().map(|&i| p[i][1]).fold(f64::NEG_INFINITY, f64::max);
                let ymin = comp.iter().map(|&i| p[i][1]).fold(f64::INFINITY, f64::min);
                if mean_z < -0.015 || (mean_ax > 0.055 && ytop < 1.56 && ymin < 1.40) {
                    for &i in comp {
                        let w = ((ytop - p[i][1]) / 0.06).clamp(0.0, 1.0);
                        p[i][1] = ytop - (ytop - p[i][1]) * (1.0 + (c.lengthen - 1.0) * w);
                    }
                }
            }
        }
        p
    }
}

// ---------------------------------------------------------------- masks

#[derive(Clone)]
pub struct Mask {
    pub w: usize,
    pub h: usize,
    pub d: Vec<u8>,
}

impl Mask {
    pub fn new(w: usize, h: usize) -> Mask {
        Mask { w, h, d: vec![0; w * h] }
    }
    fn get(&self, x: i64, y: i64) -> bool {
        x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h && self.d[y as usize * self.w + x as usize] != 0
    }
}

// Port of Pillow 10.2.0 `ImagingDrawPolygon` (fill) + `polygon_generic` for RGB images (libImaging/Draw.c),
// including its float32 arithmetic and corner handling, so triangles rasterize like `ImageDraw.polygon`.
#[derive(Clone, Copy)]
struct Edge {
    x0: i32,
    y0: i32,
    xmin: i32,
    ymin: i32,
    xmax: i32,
    ymax: i32,
    dx: f32,
}

fn add_edge(x0: i32, y0: i32, x1: i32, y1: i32) -> Edge {
    Edge {
        x0,
        y0,
        xmin: x0.min(x1),
        xmax: x0.max(x1),
        ymin: y0.min(y1),
        ymax: y0.max(y1),
        dx: if y0 == y1 { 0.0 } else { (x1 - x0) as f32 / (y1 - y0) as f32 },
    }
}

fn round_up(f: f32) -> i32 {
    (if f >= 0.0 { (f + 0.5).floor() } else { -(f.abs() + 0.5).floor() }) as i32
}
fn round_down(f: f32) -> i32 {
    (if f >= 0.0 { (f - 0.5).ceil() } else { -(f.abs() - 0.5).ceil() }) as i32
}

fn hline(m: &mut Mask, mut x0: i32, y: i32, mut x1: i32) {
    if y < 0 || y >= m.h as i32 {
        return;
    }
    if x0 < 0 {
        x0 = 0;
    } else if x0 >= m.w as i32 {
        return;
    }
    if x1 < 0 {
        return;
    }
    x1 = x1.min(m.w as i32 - 1);
    for x in x0..=x1 {
        m.d[y as usize * m.w + x as usize] = 1;
    }
}

/// Vertices are truncated to integers like Pillow's `(int)xy[i]`.
pub fn fill_tri(m: &mut Mask, p: [[f64; 2]; 3]) {
    if p.iter().any(|v| !v[0].is_finite() || !v[1].is_finite()) {
        return;
    }
    let mut xy = [0i32; 6];
    for (i, v) in p.iter().enumerate() {
        xy[2 * i] = v[0].clamp(-1e9, 1e9) as i32;
        xy[2 * i + 1] = v[1].clamp(-1e9, 1e9) as i32;
    }
    let mut e: Vec<Edge> = Vec::with_capacity(3);
    for i in 0..2 {
        let (x0, y0, x1, y1) = (xy[i * 2], xy[i * 2 + 1], xy[i * 2 + 2], xy[i * 2 + 3]);
        if y0 == y1 && i != 0 && y0 == xy[i * 2 - 1] {
            let last = e.last_mut().unwrap();
            if x1 > x0 && x0 > xy[i * 2 - 2] {
                last.xmax = x1;
                continue;
            } else if x1 < x0 && x0 < xy[i * 2 - 2] {
                last.xmin = x1;
                continue;
            }
        }
        e.push(add_edge(x0, y0, x1, y1));
    }
    if xy[4] != xy[0] || xy[5] != xy[1] {
        e.push(add_edge(xy[4], xy[5], xy[0], xy[1]));
    }
    polygon_generic(m, &e);
}

fn polygon_generic(m: &mut Mask, e: &[Edge]) {
    if e.is_empty() {
        return;
    }
    let ysize = m.h as i32;
    let (mut ymin, mut ymax) = (ysize - 1, 0);
    let mut table: Vec<Edge> = Vec::with_capacity(3);
    for ed in e {
        ymin = ymin.min(ed.ymin);
        ymax = ymax.max(ed.ymax);
        if ed.ymin == ed.ymax {
            hline(m, ed.xmin, ed.ymin, ed.xmax);
            continue;
        }
        table.push(*ed);
    }
    ymin = ymin.max(0);
    ymax = ymax.min(ysize);
    let mut xx = [0f32; 8];
    let f = |y: i32, ed: &Edge| (y - ed.y0) as f32 * ed.dx + ed.x0 as f32;
    for y in ymin..=ymax {
        let mut j = 0;
        for i in 0..table.len() {
            let cur = table[i];
            if y < cur.ymin || y > cur.ymax {
                continue;
            }
            xx[j] = f(y, &cur);
            j += 1;
            if y == cur.ymax && y < ymax {
                xx[j] = xx[j - 1]; // needed to draw consistent polygons
                j += 1;
            } else if cur.dx != 0.0 && xx[j - 1].round() == xx[j - 1] {
                // connect discontiguous corners
                for k in 0..i {
                    let other = table[k];
                    if (cur.dx > 0.0 && other.dx <= 0.0) || (cur.dx < 0.0 && other.dx >= 0.0) {
                        continue;
                    }
                    if ((y == cur.ymin && y == other.ymin) || (y == cur.ymax && y == other.ymax)) && xx[j - 1] == f(y, &other) {
                        let off = if y == ymax { -1 } else { 1 };
                        let (a, b) = (f(y + off, &cur), f(y + off, &other));
                        xx[k] = if y == cur.ymax {
                            if cur.dx > 0.0 { (a.max(b) as f64 + 1.0) as f32 } else { (a.min(b) as f64 - 1.0) as f32 }
                        } else if cur.dx > 0.0 {
                            a.min(b)
                        } else {
                            (a.max(b) as f64 + 1.0) as f32
                        };
                        break;
                    }
                }
            }
        }
        xx[..j].sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mut i = 1;
        while i < j {
            hline(m, round_up(xx[i - 1]), y, round_down(xx[i]));
            i += 2;
        }
    }
}

fn largest_component(m: &Mask) -> Mask {
    let (w, h) = (m.w, m.h);
    let mut label = vec![0u32; w * h];
    let (mut best, mut best_n, mut next) = (0u32, 0usize, 0u32);
    let mut stack = vec![];
    for s in 0..w * h {
        if m.d[s] == 0 || label[s] != 0 {
            continue;
        }
        next += 1;
        label[s] = next;
        stack.push(s);
        let mut n = 0;
        while let Some(i) = stack.pop() {
            n += 1;
            let (x, y) = (i % w, i / w);
            let mut go = |j: usize| {
                if m.d[j] != 0 && label[j] == 0 {
                    label[j] = next;
                    stack.push(j);
                }
            };
            if x > 0 { go(i - 1) }
            if x + 1 < w { go(i + 1) }
            if y > 0 { go(i - w) }
            if y + 1 < h { go(i + w) }
        }
        if n > best_n {
            best_n = n;
            best = next;
        }
    }
    Mask { w, h, d: label.iter().map(|&l| (best != 0 && l == best) as u8).collect() }
}

/// Background not 4-connected to the border becomes foreground.
fn fill_holes(m: &Mask) -> Mask {
    let (w, h) = (m.w, m.h);
    let mut seen = vec![false; w * h];
    let mut stack = vec![];
    let push = |i: usize, seen: &mut Vec<bool>, stack: &mut Vec<usize>| {
        if m.d[i] == 0 && !seen[i] {
            seen[i] = true;
            stack.push(i);
        }
    };
    for x in 0..w {
        push(x, &mut seen, &mut stack);
        push((h - 1) * w + x, &mut seen, &mut stack);
    }
    for y in 0..h {
        push(y * w, &mut seen, &mut stack);
        push(y * w + w - 1, &mut seen, &mut stack);
    }
    while let Some(i) = stack.pop() {
        let (x, y) = (i % w, i / w);
        if x > 0 { push(i - 1, &mut seen, &mut stack) }
        if x + 1 < w { push(i + 1, &mut seen, &mut stack) }
        if y > 0 { push(i - w, &mut seen, &mut stack) }
        if y + 1 < h { push(i + w, &mut seen, &mut stack) }
    }
    Mask { w, h, d: (0..w * h).map(|i| (m.d[i] != 0 || !seen[i]) as u8).collect() }
}

pub fn clean(m: &Mask) -> Mask {
    if m.w == 0 || m.h == 0 {
        return m.clone();
    }
    fill_holes(&largest_component(m))
}

// ---------------------------------------------------------------- scoring

fn iou_counts(inter: usize, a: usize, b: usize) -> f64 {
    let u = a + b - inter;
    if u == 0 { 0.0 } else { inter as f64 / u as f64 }
}

/// `np.round` semantics: round half to even.
fn nearest(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// Similarity transform (rotation + uniform scale + translation) taking model eyes to sheet eyes;
/// the model mask is pulled into sheet coordinates by inverse mapping, nearest sampling.
pub fn score_front(sheet: &Mask, model: &Mask, em: [[f64; 2]; 2], es: [[f64; 2]; 2], chin: f64) -> f64 {
    let (dm, ds) = ([em[1][0] - em[0][0], em[1][1] - em[0][1]], [es[1][0] - es[0][0], es[1][1] - es[0][1]]);
    let den = dm[0] * dm[0] + dm[1] * dm[1];
    if den == 0.0 {
        return 0.0;
    }
    let (ar, ai) = ((ds[0] * dm[0] + ds[1] * dm[1]) / den, (ds[1] * dm[0] - ds[0] * dm[1]) / den);
    let a2 = ar * ar + ai * ai;
    if a2 == 0.0 {
        return 0.0;
    }
    let b = [es[0][0] - (ar * em[0][0] - ai * em[0][1]), es[0][1] - (ai * em[0][0] + ar * em[0][1])];
    let y1 = (((chin * 1.30) as usize).min(sheet.h)).max(30);
    let (mut inter, mut na, mut nb) = (0, 0, 0);
    for y in 30.min(y1)..y1 {
        for x in 0..sheet.w {
            let (wx, wy) = (x as f64 - b[0], y as f64 - b[1]);
            let (mx, my) = ((wx * ar + wy * ai) / a2, (wy * ar - wx * ai) / a2);
            let s = sheet.d[y * sheet.w + x] != 0;
            let t = model.get(nearest(mx), nearest(my));
            na += s as usize;
            nb += t as usize;
            inter += (s && t) as usize;
        }
    }
    iou_counts(inter, na, nb)
}

pub fn score_side(sheet: &Mask, model: &Mask, me: [f64; 2], mc: [f64; 2], se: [f64; 2], sc: [f64; 2]) -> f64 {
    let dm = mc[1] - me[1];
    if dm == 0.0 {
        return 0.0;
    }
    let k = (sc[1] - se[1]) / dm;
    if k == 0.0 {
        return 0.0;
    }
    let y1 = ((sc[1] * 1.28) as usize).min(sheet.h);
    let (mut inter, mut na, mut nb) = (0, 0, 0);
    for y in 0..y1 {
        for x in 0..sheet.w {
            let (mx, my) = (me[0] + (x as f64 - se[0]) / k, me[1] + (y as f64 - se[1]) / k);
            let s = sheet.d[y * sheet.w + x] != 0;
            let t = model.get(nearest(mx), nearest(my));
            na += s as usize;
            nb += t as usize;
            inter += (s && t) as usize;
        }
    }
    iou_counts(inter, na, nb)
}

/// Crop by frame (top, anchor), trim columns to the mask extent, resize (nearest) to height 420,
/// and place on a 460x460 canvas at top 10, horizontally centred.
pub fn back_canvas(m: &Mask, frame: [f64; 2]) -> Vec<u8> {
    let mut out = vec![0u8; BACK_CANVAS * BACK_CANVAS];
    let (top, anchor) = (frame[0].max(0.0) as usize, frame[1]);
    let bottom = ((anchor + 0.25 * (anchor - frame[0])) as usize).min(m.h);
    if top >= bottom {
        return out;
    }
    let (mut c0, mut c1) = (usize::MAX, 0);
    for y in top..bottom {
        for x in 0..m.w {
            if m.d[y * m.w + x] != 0 {
                c0 = c0.min(x);
                c1 = c1.max(x);
            }
        }
    }
    if c0 == usize::MAX {
        return out;
    }
    let (cw, ch) = (c1 - c0 + 1, bottom - top);
    let nw = ((cw * BACK_H) / ch).max(1);
    let x0 = (BACK_CANVAS as i64 - nw as i64).div_euclid(2);
    for oy in 0..BACK_H {
        let sy = top + (((oy as f64 + 0.5) * ch as f64 / BACK_H as f64) as usize).min(ch - 1);
        for ox in 0..nw {
            let (cxp, cyp) = (x0 + ox as i64, 10 + oy);
            if cxp < 0 || cxp >= BACK_CANVAS as i64 || cyp >= BACK_CANVAS {
                continue;
            }
            let sx = c0 + (((ox as f64 + 0.5) * cw as f64 / nw as f64) as usize).min(cw - 1);
            out[cyp * BACK_CANVAS + cxp as usize] = m.d[sy * m.w + sx];
        }
    }
    out
}

pub fn iou_canvas(a: &[u8], b: &[u8]) -> f64 {
    let (mut i, mut na, mut nb) = (0, 0, 0);
    for (x, y) in a.iter().zip(b) {
        na += (*x != 0) as usize;
        nb += (*y != 0) as usize;
        i += (*x != 0 && *y != 0) as usize;
    }
    iou_counts(i, na, nb)
}

// ---------------------------------------------------------------- context

pub struct Ctx {
    cfg: Config,
    hair: HairData,
    tris: Vec<[usize; 3]>,
    statics: [Mask; 3],
    sheets: [Mask; 3],
    sheet_back: Vec<u8>,
    fill_visible: bool,
}

fn project(cfg: &Config, view: usize, p: V3) -> [f64; 2] {
    let sy = cfg.cy - (p[1] - cfg.centre_y) * cfg.scale;
    let sx = match view {
        0 => cfg.cx + p[0] * cfg.scale,
        1 => cfg.cx + p[2] * cfg.scale,
        _ => cfg.cx - p[0] * cfg.scale,
    };
    [sx, sy]
}

fn load_sheet(path: &Path) -> R<Mask> {
    let im = image::open(path).map_err(|e| format!("{}: {e}", path.display()))?.to_rgb8();
    let (w, h) = (im.width() as usize, im.height() as usize);
    let d = im.pixels().map(|p| ((p[0] as u32 + p[1] as u32 + p[2] as u32) < 700) as u8).collect();
    Ok(clean(&Mask { w, h, d }))
}

impl Ctx {
    pub fn load(glb: &Glb, cfg: Config) -> R<Ctx> {
        let prims = glb.all_prims();
        let is_hair = |r: &PrimRef| glb.json["meshes"][r.mesh]["name"].as_str().map_or(false, |n| n.starts_with(&cfg.prefix));
        let target: PrimRef = prims.iter().find(|r| is_hair(r)).cloned().ok_or(format!("no mesh whose name starts with '{}'", cfg.prefix))?;
        let tp = SkinnedPrim::load(glb, &target)?;
        let raw = std::fs::read(&cfg.tail_mask).map_err(|e| format!("{}: {e}", cfg.tail_mask.display()))?;
        let tail = parse_mask_file(&raw)?;
        if tail.len() != tp.pos.len() {
            return Err(format!("tail mask has {} entries but the hair prim has {} vertices", tail.len(), tp.pos.len()));
        }
        let mut statics = [Mask::new(cfg.w, cfg.h), Mask::new(cfg.w, cfg.h), Mask::new(cfg.w, cfg.h)];
        for r in prims.iter().filter(|r| (r.mesh, r.prim) != (target.mesh, target.prim)) {
            let sp = SkinnedPrim::load(glb, r)?;
            for (v, m) in statics.iter_mut().enumerate() {
                for t in &sp.tris {
                    fill_tri(m, t.map(|i| project(&cfg, v, sp.pos[i])));
                }
            }
        }
        let sheets = [load_sheet(&cfg.sheets[0])?, load_sheet(&cfg.sheets[1])?, load_sheet(&cfg.sheets[2])?];
        let sheet_back = back_canvas(&sheets[2], cfg.back_sheet);
        let fill_visible = (0..3).map(|k| (cfg.fill[k] as i32 - cfg.bg[k] as i32).abs()).sum::<i32>() > 45;
        let hair = HairData::new(tp.pos, &tp.tris, tail);
        Ok(Ctx { cfg, hair, tris: tp.tris, statics, sheets, sheet_back, fill_visible })
    }

    fn render(&self, c: &Candidate) -> [Mask; 3] {
        let pos = self.hair.apply(c, self.cfg.pivot_y, self.cfg.pivot_z);
        let mut out = self.statics.clone();
        for (v, m) in out.iter_mut().enumerate() {
            for t in &self.tris {
                fill_tri(m, t.map(|i| project(&self.cfg, v, pos[i])));
            }
        }
        out
    }

    pub fn score(&self, c: &Candidate) -> ([f64; 3], [Mask; 3]) {
        let cov = self.render(c);
        let model: Vec<Mask> = cov.iter().map(|m| if self.fill_visible { clean(m) } else { Mask::new(m.w, m.h) }).collect();
        let g = &self.cfg;
        let front = score_front(&self.sheets[0], &model[0], g.eyes_model, g.eyes_sheet, g.chin_front);
        let side = score_side(&self.sheets[1], &model[1], g.side_model_eye, g.side_model_chin, g.side_sheet_eye, g.side_sheet_chin);
        let back = iou_canvas(&self.sheet_back, &back_canvas(&model[2], g.back_model));
        ([front, side, back], cov)
    }

    fn save_png(&self, m: &Mask, path: &Path) -> R<()> {
        let raw: Vec<u8> = m.d.iter().flat_map(|&v| if v != 0 { self.cfg.fill } else { self.cfg.bg }).collect();
        image::RgbImage::from_raw(m.w as u32, m.h as u32, raw).ok_or("png buffer")?.save(path).map_err(|e| format!("{}: {e}", path.display()))
    }
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

pub fn run(mesh: &Path, config: &Path, candidates: &Path, render_dir: Option<&Path>) -> R<Value> {
    let read_json = |p: &Path| -> R<Value> {
        serde_json::from_slice(&std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?).map_err(|e| format!("{}: {e}", p.display()))
    };
    let cfg = Config::parse(&read_json(config)?, config.parent().unwrap_or(Path::new(".")))?;
    let cands = parse_candidates(&read_json(candidates)?)?;
    let glb = Glb::parse(&std::fs::read(mesh).map_err(|e| format!("{}: {e}", mesh.display()))?)?;
    let ctx = Ctx::load(&glb, cfg)?;
    if let Some(d) = render_dir {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let rows: Vec<Value> = cands
        .par_iter()
        .map(|c| {
            let (s, cov) = ctx.score(c);
            if let Some(d) = render_dir {
                for (m, v) in cov.iter().zip(VIEWS) {
                    ctx.save_png(m, &d.join(format!("{}-{v}.png", c.name)))?;
                }
            }
            Ok(json!({"name": c.name, "front": r3(s[0]), "side": r3(s[1]), "back": r3(s[2])}))
        })
        .collect::<R<_>>()?;
    Ok(Value::Array(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(pitch: f64, mirror: bool, widen: f64, lengthen: f64) -> Candidate {
        Candidate { name: "t".into(), pitch, mirror, widen, lengthen }
    }

    fn rect(w: usize, h: usize, x0: usize, y0: usize, x1: usize, y1: usize) -> Mask {
        let mut m = Mask::new(w, h);
        for y in y0..=y1 {
            for x in x0..=x1 {
                m.d[y * w + x] = 1;
            }
        }
        m
    }

    fn npy(descr: &str, shape: &str, body: &[u8]) -> Vec<u8> {
        let mut h = format!("{{'descr': '{descr}', 'fortran_order': False, 'shape': {shape}, }}").into_bytes();
        while (10 + h.len() + 1) % 64 != 0 {
            h.push(b' ');
        }
        h.push(b'\n');
        let mut o = b"\x93NUMPY\x01\x00".to_vec();
        o.extend((h.len() as u16).to_le_bytes());
        o.extend(h);
        o.extend(body);
        o
    }

    #[test]
    fn mask_file_formats() {
        assert_eq!(parse_mask_file(&npy("|b1", "(4,)", &[1, 0, 1, 0])).unwrap(), [true, false, true, false]);
        let f: Vec<u8> = [0.0f32, 2.0].iter().flat_map(|x| x.to_le_bytes()).collect();
        assert_eq!(parse_mask_file(&npy("<f4", "(2,)", &f)).unwrap(), [false, true]);
        assert_eq!(parse_mask_file(b"0 1\n1 0\n").unwrap(), [false, true, true, false]);
        assert!(parse_mask_file(&npy("|b1", "(9,)", &[1, 0])).is_err());
    }

    /// comp A = vertices 0..3 (non-tail), comp B = vertices 3..6 (tail)
    fn hair(a: [V3; 3], b: [V3; 3]) -> HairData {
        let pos = a.iter().chain(&b).copied().collect();
        HairData::new(pos, &[[0, 1, 2], [3, 4, 5]], vec![false, false, false, true, true, true])
    }

    #[test]
    fn components_and_tail_fraction() {
        let h = hair([[0.; 3]; 3], [[0.; 3]; 3]);
        assert_eq!(h.comps, vec![vec![0, 1, 2]]); // tail-only component excluded
        // 3 of 6 tail (fraction 0.5) is still a non-tail component
        let h = HairData::new(vec![[0.; 3]; 6], &[[0, 1, 2], [2, 3, 4], [4, 5, 0]], vec![true, true, true, false, false, false]);
        assert_eq!(h.comps.len(), 1);
    }

    #[test]
    fn pitch_mirror_widen_lengthen() {
        let a = [[0.1, 1.5, 0.0], [0.2, 1.4, 0.0], [0.15, 1.3, 0.0]];
        let b = [[0.3, 1.6, 0.94], [0.3, 1.6, 0.94], [0.3, 1.6, 0.94]];
        let h = hair(a, b);
        let p = h.apply(&cand(90.0, false, 1.0, 1.0), 1.60, -0.06);
        assert!((p[3][1] - 0.6).abs() < 1e-9 && (p[3][2] + 0.06).abs() < 1e-9, "{:?}", p[3]);
        assert_eq!(p[0], a[0]); // non-tail untouched by pitch
        let p = h.apply(&cand(0.0, true, 1.0, 1.0), 1.60, -0.06);
        assert_eq!((p[3][0], p[0][0]), (-0.3, 0.1));
        let p = h.apply(&cand(0.0, false, 1.1, 1.0), 1.60, -0.06);
        assert!((p[0][0] - 0.11).abs() < 1e-12 && (p[1][0] - 0.21).abs() < 1e-12 && p[3][0] == 0.3); // rx = 0.1 from min-index vertex
        let p = h.apply(&cand(0.0, false, 1.0, 2.0), 1.60, -0.06);
        assert!((p[0][1] - 1.5).abs() < 1e-12 && (p[1][1] - 1.3).abs() < 1e-12 && (p[2][1] - 1.1).abs() < 1e-12, "{:?}", p);
    }

    #[test]
    fn lengthen_condition_and_widen_first() {
        // mean|x| = 0.05 <= 0.055 and mean z = 0: not lengthened
        let a = [[0.05, 1.5, 0.0], [0.05, 1.3, 0.0], [0.05, 1.35, 0.0]];
        let h = hair(a, [[0.; 3]; 3]);
        assert_eq!(h.apply(&cand(0.0, false, 1.0, 2.0), 1.6, -0.06)[1], a[1]);
        // widen 1.2 first moves mean|x| to 0.06 > 0.055, so lengthen now applies
        let p = h.apply(&cand(0.0, false, 1.2, 2.0), 1.6, -0.06);
        assert!((p[1][0] - 0.06).abs() < 1e-12 && (p[1][1] - 1.1).abs() < 1e-12, "{:?}", p[1]);
        // mean z < -0.015 qualifies by itself
        let a = [[0.0, 1.5, -0.02], [0.0, 1.3, -0.02], [0.0, 1.35, -0.02]];
        let h = hair(a, [[0.; 3]; 3]);
        assert!(h.apply(&cand(0.0, false, 1.0, 2.0), 1.6, -0.06)[1][1] < 1.3);
    }

    #[test]
    fn nearest_is_round_half_to_even() {
        assert_eq!([0.5, 1.5, 2.5, -0.5, -1.5, 2.4, 2.6].map(nearest), [0, 2, 2, 0, -2, 2, 3]);
    }

    #[test]
    fn mask_ops() {
        let mut m = rect(20, 20, 0, 0, 4, 4);
        for (x, y) in [(10, 10), (11, 10)] {
            m.d[y * 20 + x] = 1; // small blob
        }
        let c = largest_component(&m);
        assert_eq!(c.d.iter().map(|&v| v as usize).sum::<usize>(), 25);
        let mut ring = rect(10, 10, 2, 2, 7, 7);
        for y in 4..=5 {
            for x in 4..=5 {
                ring.d[y * 10 + x] = 0;
            }
        }
        assert_eq!(fill_holes(&ring).d.iter().map(|&v| v as usize).sum::<usize>(), 36);
        let mut t = Mask::new(8, 8);
        fill_tri(&mut t, [[0.2, 0.0], [4.0, 0.0], [0.0, 4.0]]);
        let on = |x: usize, y: usize| t.d[y * 8 + x] != 0;
        assert!(on(0, 0) && on(4, 0) && on(0, 4) && on(2, 2) && !on(4, 4) && !on(5, 0));
    }

    #[test]
    fn scoring_identity_and_invariances() {
        let m = rect(200, 200, 50, 60, 150, 160);
        let eyes = [[80.0, 80.0], [120.0, 80.0]];
        assert_eq!(score_front(&m, &m, eyes, eyes, 140.0), 1.0);
        assert_eq!(score_side(&m, &m, [80., 80.], [80., 120.], [80., 80.], [80., 120.]), 1.0);
        // sheet is the model scaled 2x about the origin, landmarks scaled accordingly
        let big = rect(400, 400, 100, 120, 301, 321);
        let es = [[160.0, 160.0], [240.0, 160.0]];
        assert!(score_front(&big, &m, eyes, es, 280.0) > 0.95);
        // back: cropping by frame and trimming columns makes a horizontal shift irrelevant
        let a = back_canvas(&rect(300, 300, 50, 60, 150, 160), [60.0, 160.0]);
        let b = back_canvas(&rect(300, 300, 120, 60, 220, 160), [60.0, 160.0]);
        assert_eq!(iou_canvas(&a, &b), 1.0);
        let c = back_canvas(&rect(300, 300, 50, 60, 100, 160), [60.0, 160.0]);
        assert!(iou_canvas(&a, &c) < 0.9);
    }
}
