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

// Pillow's ROUND_UP / ROUND_DOWN in float32 arithmetic. The int conversions replace floor/ceil
// (libm calls on baseline x86-64); all values here are far inside the i32 range.
#[inline]
fn round_up(f: f32) -> i32 {
    // f >= 0: floor(f + 0.5) (argument positive, so truncation is floor); f < 0: -floor(|f| + 0.5)
    if f >= 0.0 { (f + 0.5) as i32 } else { -((-f + 0.5) as i32) }
}

#[inline]
fn ceil_i(x: f32) -> i32 {
    let i = x as i32; // truncation toward zero
    if (i as f32) < x { i + 1 } else { i }
}

#[inline]
fn round_down(f: f32) -> i32 {
    // f >= 0: ceil(f - 0.5); f < 0: -ceil(|f| - 0.5)
    if f >= 0.0 { ceil_i(f - 0.5) } else { -ceil_i(-f - 0.5) }
}

#[inline]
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
    if x0 <= x1 {
        let o = y as usize * m.w;
        m.d[o + x0 as usize..=o + x1 as usize].fill(1);
    }
}

/// Sentinel for vertices that are not finite (the triangle is skipped, as Pillow would reject it upstream).
pub const BAD_VERTEX: [i32; 2] = [i32::MIN, i32::MIN];

/// Truncation to integers like Pillow's `(int)xy[i]`.
#[inline]
pub fn trunc_vertex(p: [f64; 2]) -> [i32; 2] {
    if p[0].is_finite() && p[1].is_finite() {
        [p[0].clamp(-1e9, 1e9) as i32, p[1].clamp(-1e9, 1e9) as i32]
    } else {
        BAD_VERTEX
    }
}

pub fn fill_tri(m: &mut Mask, p: [[f64; 2]; 3]) {
    fill_tri_i(m, p.map(trunc_vertex));
}

pub fn fill_tri_i(m: &mut Mask, v: [[i32; 2]; 3]) {
    if v.contains(&BAD_VERTEX) {
        return;
    }
    // Triangles that cannot touch the canvas draw nothing (spans stay within the x-range +-1).
    let (w, h) = (m.w as i32, m.h as i32);
    if v.iter().all(|p| p[1] < 0) || v.iter().all(|p| p[1] > h) || v.iter().all(|p| p[0] < -2) || v.iter().all(|p| p[0] > w + 1) {
        return;
    }
    let xy = [v[0][0], v[0][1], v[1][0], v[1][1], v[2][0], v[2][1]];
    let mut e = [Edge { x0: 0, y0: 0, xmin: 0, ymin: 0, xmax: 0, ymax: 0, dx: 0.0 }; 3];
    let mut n = 0;
    for i in 0..2 {
        let (x0, y0, x1, y1) = (xy[i * 2], xy[i * 2 + 1], xy[i * 2 + 2], xy[i * 2 + 3]);
        if y0 == y1 && i != 0 && y0 == xy[i * 2 - 1] {
            if x1 > x0 && x0 > xy[i * 2 - 2] {
                e[n - 1].xmax = x1;
                continue;
            } else if x1 < x0 && x0 < xy[i * 2 - 2] {
                e[n - 1].xmin = x1;
                continue;
            }
        }
        e[n] = add_edge(x0, y0, x1, y1);
        n += 1;
    }
    if xy[4] != xy[0] || xy[5] != xy[1] {
        e[n] = add_edge(xy[4], xy[5], xy[0], xy[1]);
        n += 1;
    }
    polygon_generic(m, &e[..n]);
}

fn polygon_generic(m: &mut Mask, e: &[Edge]) {
    if e.is_empty() {
        return;
    }
    let ysize = m.h as i32;
    let (mut ymin, mut ymax) = (ysize - 1, 0);
    let mut table = [e[0]; 3];
    let mut tn = 0;
    for ed in e {
        ymin = ymin.min(ed.ymin);
        ymax = ymax.max(ed.ymax);
        if ed.ymin == ed.ymax {
            hline(m, ed.xmin, ed.ymin, ed.xmax);
            continue;
        }
        table[tn] = *ed;
        tn += 1;
    }
    ymin = ymin.max(0);
    ymax = ymax.min(ysize);
    let mut xx = [0f32; 8];
    let f = |y: i32, ed: &Edge| (y - ed.y0) as f32 * ed.dx + ed.x0 as f32;
    for y in ymin..=ymax {
        let mut j = 0;
        for i in 0..tn {
            let cur = table[i];
            if y < cur.ymin || y > cur.ymax {
                continue;
            }
            xx[j] = f(y, &cur);
            j += 1;
            if y == cur.ymax && y < ymax {
                xx[j] = xx[j - 1]; // needed to draw consistent polygons
                j += 1;
            } else if cur.dx != 0.0 && (xx[j - 1] as i32) as f32 == xx[j - 1] {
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
        // insertion sort (j <= 6)
        for a in 1..j {
            let mut b = a;
            while b > 0 && xx[b - 1] > xx[b] {
                xx.swap(b - 1, b);
                b -= 1;
            }
        }
        let mut i = 1;
        while i < j {
            hline(m, round_up(xx[i - 1]), y, round_down(xx[i]));
            i += 2;
        }
    }
}

struct Runs {
    row: Vec<u32>, // offsets into x0/x1 per row (h + 1 entries)
    x0: Vec<u32>,
    x1: Vec<u32>, // inclusive
}

fn runs_of(m: &Mask, value: u8) -> Runs {
    // Words made only of non-`value` bytes / only of `value` bytes (mask bytes are 0 or 1).
    let (other, same) = if value == 1 { (0u64, 0x0101010101010101u64) } else { (0x0101010101010101u64, 0u64) };
    let word = |row: &[u8], x: usize| u64::from_ne_bytes(row[x..x + 8].try_into().unwrap());
    let mut r = Runs { row: Vec::with_capacity(m.h + 1), x0: vec![], x1: vec![] };
    for y in 0..m.h {
        r.row.push(r.x0.len() as u32);
        let row = &m.d[y * m.w..(y + 1) * m.w];
        let mut x = 0;
        while x < m.w {
            while x + 8 <= m.w && word(row, x) == other {
                x += 8;
            }
            if x >= m.w {
                break;
            }
            if row[x] != value {
                x += 1;
                continue;
            }
            let s = x;
            loop {
                while x + 8 <= m.w && word(row, x) == same {
                    x += 8;
                }
                if x < m.w && row[x] == value {
                    x += 1;
                } else {
                    break;
                }
            }
            r.x0.push(s as u32);
            r.x1.push(x as u32 - 1);
        }
    }
    r.row.push(r.x0.len() as u32);
    r
}

fn uf_find(p: &mut [u32], mut i: u32) -> u32 {
    while p[i as usize] != i {
        p[i as usize] = p[p[i as usize] as usize];
        i = p[i as usize];
    }
    i
}

/// Union-find over 4-connected runs (runs on adjacent rows connect when their column ranges overlap).
/// Roots are always the smallest run index of the component.
fn link_runs(r: &Runs, h: usize) -> Vec<u32> {
    let mut p: Vec<u32> = (0..r.x0.len() as u32).collect();
    for y in 1..h {
        let (mut i, ie) = (r.row[y - 1] as usize, r.row[y] as usize);
        let (mut j, je) = (r.row[y] as usize, r.row[y + 1] as usize);
        while i < ie && j < je {
            if r.x0[i] <= r.x1[j] && r.x0[j] <= r.x1[i] {
                let (a, b) = (uf_find(&mut p, i as u32), uf_find(&mut p, j as u32));
                if a != b {
                    p[a.max(b) as usize] = a.min(b);
                }
            }
            if r.x1[i] < r.x1[j] { i += 1 } else { j += 1 }
        }
    }
    p
}

fn largest_component(m: &Mask) -> Mask {
    let (w, h) = (m.w, m.h);
    let r = runs_of(m, 1);
    let n = r.x0.len();
    let mut p = link_runs(&r, h);
    let mut size = vec![0usize; n];
    for i in 0..n {
        let root = uf_find(&mut p, i as u32) as usize;
        size[root] += (r.x1[i] - r.x0[i] + 1) as usize;
    }
    let (mut best, mut best_n) = (usize::MAX, 0usize);
    for i in 0..n {
        if size[i] > best_n {
            best_n = size[i];
            best = i;
        }
    }
    let mut out = Mask::new(w, h);
    for y in 0..h {
        for i in r.row[y] as usize..r.row[y + 1] as usize {
            if best != usize::MAX && uf_find(&mut p, i as u32) as usize == best {
                out.d[y * w + r.x0[i] as usize..=y * w + r.x1[i] as usize].fill(1);
            }
        }
    }
    out
}

/// Background not 4-connected to the border becomes foreground.
fn fill_holes(m: &Mask) -> Mask {
    let (w, h) = (m.w, m.h);
    let r = runs_of(m, 0);
    let n = r.x0.len();
    let mut p = link_runs(&r, h);
    let mut seeded = vec![false; n];
    for y in 0..h {
        for i in r.row[y] as usize..r.row[y + 1] as usize {
            if y == 0 || y == h - 1 || r.x0[i] == 0 || r.x1[i] as usize == w - 1 {
                seeded[uf_find(&mut p, i as u32) as usize] = true;
            }
        }
    }
    let mut out = Mask { w, h, d: vec![1; w * h] };
    for y in 0..h {
        for i in r.row[y] as usize..r.row[y + 1] as usize {
            if seeded[uf_find(&mut p, i as u32) as usize] {
                out.d[y * w + r.x0[i] as usize..=y * w + r.x1[i] as usize].fill(0);
            }
        }
    }
    out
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

/// Inclusive bounding box (x0, y0, x1, y1) of the foreground pixels.
fn bbox(m: &Mask) -> Option<(usize, usize, usize, usize)> {
    let (mut x0, mut x1, mut y0, mut y1) = (usize::MAX, 0, usize::MAX, 0);
    for y in 0..m.h {
        let row = &m.d[y * m.w..(y + 1) * m.w];
        if let Some(f) = row.iter().position(|&v| v != 0) {
            let l = row.iter().rposition(|&v| v != 0).unwrap();
            x0 = x0.min(f);
            x1 = x1.max(l);
            y0 = y0.min(y);
            y1 = y;
        }
    }
    (y0 != usize::MAX).then_some((x0, y0, x1, y1))
}

fn count_rows(m: &Mask, y0: usize, y1: usize) -> usize {
    m.d[y0 * m.w..y1.max(y0) * m.w].iter().map(|&v| (v != 0) as usize).sum()
}

/// Sheet-space pixel window (x0, y0, x1, y1; inclusive, clipped to the sheet and the row band) that can
/// receive model foreground: the forward image of the model's bounding box (expanded by the 0.5 px
/// nearest-sampling reach and a safety margin).
fn window(sheet: &Mask, model: &Mask, rows: (usize, usize), fwd: impl Fn(f64, f64) -> (f64, f64), reach: f64) -> Option<(usize, usize, usize, usize)> {
    let (bx0, by0, bx1, by1) = bbox(model)?;
    let (lx, hx, ly, hy) = (bx0 as f64 - 0.5, bx1 as f64 + 0.5, by0 as f64 - 0.5, by1 as f64 + 0.5);
    let pts = [fwd(lx, ly), fwd(hx, ly), fwd(lx, hy), fwd(hx, hy)];
    let m = reach.ceil() + 2.0;
    let lo = |i: usize| pts.iter().map(|p| if i == 0 { p.0 } else { p.1 }).fold(f64::INFINITY, f64::min) - m;
    let hi = |i: usize| pts.iter().map(|p| if i == 0 { p.0 } else { p.1 }).fold(f64::NEG_INFINITY, f64::max) + m;
    let cl = |v: f64, max: usize| v.clamp(0.0, max as f64);
    let (x0, x1) = (cl(lo(0).floor(), sheet.w), cl(hi(0).ceil(), sheet.w.saturating_sub(1)));
    let (y0, y1) = (cl(lo(1).floor(), sheet.h).max(rows.0 as f64), cl(hi(1).ceil(), sheet.h).min(rows.1 as f64 - 1.0));
    (x0 <= x1 && y0 <= y1).then_some((x0 as usize, y0 as usize, x1 as usize, y1 as usize))
}

/// Counts (sheet foreground in the band, warped-model foreground, overlap) and returns the IoU.
fn band_iou(sheet: &Mask, model: &Mask, rows: (usize, usize), win: Option<(usize, usize, usize, usize)>, src: impl Fn(f64, f64) -> (f64, f64)) -> f64 {
    let na = count_rows(sheet, rows.0, rows.1);
    let (mut inter, mut nb) = (0, 0);
    if let Some((x0, y0, x1, y1)) = win {
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (mx, my) = src(x as f64, y as f64);
                if model.get(nearest(mx), nearest(my)) {
                    nb += 1;
                    inter += (sheet.d[y * sheet.w + x] != 0) as usize;
                }
            }
        }
    }
    iou_counts(inter, na, nb)
}

/// Similarity transform (rotation + uniform scale + translation) taking model eyes to sheet eyes;
/// the model mask is pulled into sheet coordinates by inverse mapping, nearest sampling (`np.round`).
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
    let rows = (30.min(y1), y1);
    let win = window(sheet, model, rows, |mx, my| (ar * mx - ai * my + b[0], ai * mx + ar * my + b[1]), a2.sqrt() * 0.5);
    band_iou(sheet, model, rows, win, |x, y| {
        let (wx, wy) = (x - b[0], y - b[1]);
        ((wx * ar + wy * ai) / a2, (wy * ar - wx * ai) / a2)
    })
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
    let rows = (0, ((sc[1] * 1.28) as usize).min(sheet.h));
    let win = window(sheet, model, rows, |mx, my| (se[0] + (mx - me[0]) * k, se[1] + (my - me[1]) * k), k.abs() * 0.5);
    band_iou(sheet, model, rows, win, |x, y| (me[0] + (x - se[0]) / k, me[1] + (y - se[1]) / k))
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
            let pv: Vec<[i32; 2]> = pos.iter().map(|&p| trunc_vertex(project(&self.cfg, v, p))).collect();
            for t in &self.tris {
                fill_tri_i(m, [pv[t[0]], pv[t[1]], pv[t[2]]]);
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

    /// Straightforward pixel-wise BFS versions (the original implementation), kept as references.
    fn clean_reference(m: &Mask) -> Mask {
        let (w, h) = (m.w, m.h);
        let mut label = vec![0u32; w * h];
        let (mut best, mut best_n, mut next) = (0u32, 0usize, 0u32);
        let mut stack = vec![];
        let nb = |i: usize| {
            let (x, y) = (i % w, i / w);
            [(x > 0).then(|| i - 1), (x + 1 < w).then(|| i + 1), (y > 0).then(|| i - w), (y + 1 < h).then(|| i + w)]
        };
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
                for j in nb(i).into_iter().flatten() {
                    if m.d[j] != 0 && label[j] == 0 {
                        label[j] = next;
                        stack.push(j);
                    }
                }
            }
            if n > best_n {
                best_n = n;
                best = next;
            }
        }
        let big: Vec<u8> = label.iter().map(|&l| (best != 0 && l == best) as u8).collect();
        let mut seen = vec![false; w * h];
        for i in 0..w * h {
            let (x, y) = (i % w, i / w);
            if big[i] == 0 && (x == 0 || y == 0 || x == w - 1 || y == h - 1) && !seen[i] {
                seen[i] = true;
                stack.push(i);
                while let Some(k) = stack.pop() {
                    for j in nb(k).into_iter().flatten() {
                        if big[j] == 0 && !seen[j] {
                            seen[j] = true;
                            stack.push(j);
                        }
                    }
                }
            }
        }
        Mask { w, h, d: (0..w * h).map(|i| (big[i] != 0 || !seen[i]) as u8).collect() }
    }

    #[test]
    fn clean_matches_pixelwise_reference() {
        let mut s = 99u64;
        let mut rnd = move || {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (s >> 33) as u32
        };
        for case in 0..400 {
            let (w, h) = [(1, 17), (17, 1), (2, 2), (37, 29), (64, 40), (100, 9)][case % 6];
            let density = [8, 30, 50, 70, 92][case % 5]; // percent
            let mut m = Mask::new(w, h);
            for v in m.d.iter_mut() {
                *v = (rnd() % 100 < density) as u8;
            }
            if case % 7 == 0 {
                // add a solid frame/ring so holes and enclosed regions occur
                for x in 0..w { m.d[(h / 3) * w + x] = 1; m.d[(h - 1 - h / 3) * w + x] = 1; }
            }
            let (a, b) = (clean(&m), clean_reference(&m));
            assert_eq!(a.d, b.d, "case {case} ({w}x{h}, density {density}%)");
        }
    }

    // ---- original full-scan scorers, kept as references for the windowed versions
    /// Similarity transform (rotation + uniform scale + translation) taking model eyes to sheet eyes;
    /// the model mask is pulled into sheet coordinates by inverse mapping, nearest sampling.
    fn score_front_ref(sheet: &Mask, model: &Mask, em: [[f64; 2]; 2], es: [[f64; 2]; 2], chin: f64) -> f64 {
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
    
    fn score_side_ref(sheet: &Mask, model: &Mask, me: [f64; 2], mc: [f64; 2], se: [f64; 2], sc: [f64; 2]) -> f64 {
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

    #[test]
    fn windowed_scoring_equals_full_scan() {
        let mut s = 4242u64;
        let mut rnd = move || {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((s >> 11) as f64) / ((1u64 << 53) as f64)
        };
        let blob = |rnd: &mut dyn FnMut() -> f64, w: usize, h: usize| {
            let mut m = Mask::new(w, h);
            for _ in 0..4 {
                let (x0, y0) = ((rnd() * (w as f64 - 10.0)) as usize, (rnd() * (h as f64 - 10.0)) as usize);
                let (x1, y1) = ((x0 + 5 + (rnd() * (w - x0 - 5) as f64) as usize).min(w - 1), (y0 + 5 + (rnd() * (h - y0 - 5) as f64) as usize).min(h - 1));
                for y in y0..=y1 { for x in x0..=x1 { m.d[y * w + x] = (rnd() < 0.9) as u8; } }
            }
            m
        };
        for case in 0..300 {
            let (sheet, model) = (blob(&mut rnd, 120 + case % 40, 90 + case % 30), blob(&mut rnd, 150, 110));
            let sc = 0.4 + rnd() * 2.0;
            let ang = (rnd() - 0.5) * 1.2;
            let em = [[40.0 + rnd() * 20.0, 40.0 + rnd() * 10.0], [90.0 + rnd() * 20.0, 40.0 + rnd() * 10.0]];
            let (dx, dy) = (em[1][0] - em[0][0], em[1][1] - em[0][1]);
            let (c, sn) = (ang.cos() * sc, ang.sin() * sc);
            let s0 = [rnd() * 60.0, rnd() * 40.0];
            let es = [s0, [s0[0] + c * dx - sn * dy, s0[1] + sn * dx + c * dy]];
            let chin = 20.0 + rnd() * 100.0;
            assert_eq!(score_front(&sheet, &model, em, es, chin), score_front_ref(&sheet, &model, em, es, chin), "front case {case}");
            let (me, mc) = ([em[0][0], em[0][1]], [em[0][0] + rnd() * 8.0, em[0][1] + 20.0 + rnd() * 30.0]);
            let (se, sc2) = ([es[0][0], es[0][1]], [es[0][0] + rnd() * 8.0, es[0][1] + 10.0 + rnd() * 50.0]);
            assert_eq!(score_side(&sheet, &model, me, mc, se, sc2), score_side_ref(&sheet, &model, me, mc, se, sc2), "side case {case}");
        }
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
