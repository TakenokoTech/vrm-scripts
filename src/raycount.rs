use crate::glb::Glb;
use rayon::prelude::*;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};

type R<T> = Result<T, String>;
type V3 = [f64; 3];

pub struct Body {
    pub pos: Vec<V3>,
    pub tris: Vec<[usize; 3]>,
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

struct Tri {
    a: V3,
    e1: V3,
    e2: V3,
    lo: V3,
    hi: V3,
}

fn prep(b: &Body) -> Vec<Tri> {
    b.tris
        .iter()
        .map(|t| {
            let (a, bb, c) = (b.pos[t[0]], b.pos[t[1]], b.pos[t[2]]);
            let mut lo = a;
            let mut hi = a;
            for p in [bb, c] {
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
            Tri { a, e1: sub(bb, a), e2: sub(c, a), lo, hi }
        })
        .collect()
}

fn inside_dir(p: V3, d: V3, axis: usize, tris: &[Tri]) -> bool {
    let (o1, o2) = ((axis + 1) % 3, (axis + 2) % 3);
    let mut n = 0u32;
    for t in tris {
        // Conservative prefilter on the two axes orthogonal to the ray; margin keeps
        // grazing hits (u,v at the 0/1 boundary) from being dropped by rounding.
        let m = 1e-6;
        if p[o1] < t.lo[o1] - m || p[o1] > t.hi[o1] + m || p[o2] < t.lo[o2] - m || p[o2] > t.hi[o2] + m || p[axis] > t.hi[axis] + m {
            continue;
        }
        let pv = cross(d, t.e2);
        let det = dot(t.e1, pv);
        if det.abs() <= 1e-10 {
            continue;
        }
        let tv = sub(p, t.a);
        let u = dot(tv, pv) / det;
        let qv = cross(tv, t.e1);
        let v = dot(d, qv) / det;
        let tt = dot(t.e2, qv) / det;
        if u >= 0.0 && v >= 0.0 && u + v <= 1.0 && tt > 1e-7 {
            n += 1;
        }
    }
    n % 2 == 1
}

pub fn inside_flags(skirt: &[V3], body: &Body) -> Vec<bool> {
    let tris = prep(body);
    skirt
        .par_iter()
        .map(|&p| inside_dir(p, [1.0, 0.0, 0.0], 0, &tris) && inside_dir(p, [0.0, 0.0, 1.0], 2, &tris))
        .collect()
}

pub fn clearance_mm(skirt: &[V3], body: &[V3]) -> (f64, f64) {
    let mut d: Vec<f64> = skirt
        .par_iter()
        .map(|p| {
            let mut m = f64::INFINITY;
            for q in body {
                let (x, y, z) = (p[0] - q[0], p[1] - q[1], p[2] - q[2]);
                let s = x * x + y * y + z * z;
                if s < m {
                    m = s;
                }
            }
            m.sqrt()
        })
        .collect();
    d.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = d.len();
    let rank = 0.05 * (n as f64 - 1.0);
    let i = rank.floor() as usize;
    let f = rank - i as f64;
    let p5 = if i + 1 < n { d[i] + (d[i + 1] - d[i]) * f } else { d[i] };
    (d[0] * 1000.0, p5 * 1000.0)
}

fn r(x: f64, n: i32) -> f64 {
    let k = 10f64.powi(n);
    (x * k).round() / k
}

fn pos_of(v: &Value, what: &str) -> R<Vec<V3>> {
    let a = v.as_array().ok_or(format!("{what}: pos is not an array"))?;
    a.iter()
        .map(|p| {
            let p = p.as_array().filter(|p| p.len() == 3).ok_or(format!("{what}: bad pos entry"))?;
            let f = |i: usize| p[i].as_f64().ok_or(format!("{what}: non-numeric pos"));
            Ok([f(0)?, f(1)?, f(2)?])
        })
        .collect()
}

fn idx_of(v: &Value, nv: usize, what: &str) -> R<Vec<usize>> {
    let a = v.as_array().ok_or(format!("{what}: idx is not an array"))?;
    if a.len() % 3 != 0 {
        return Err(format!("{what}: idx length not a multiple of 3"));
    }
    a.iter()
        .map(|x| x.as_u64().map(|x| x as usize).filter(|&x| x < nv).ok_or(format!("{what}: bad vertex index")))
        .collect()
}

fn mesh_of_kind<'a>(d: &'a Value, kind: &str) -> R<&'a Value> {
    d["meshes"]
        .as_array()
        .ok_or("dump: meshes missing")?
        .iter()
        .find(|m| m["kind"].as_str() == Some(kind))
        .ok_or(format!("dump: no mesh with kind \"{kind}\""))
}

fn dedup_tris(idx: &[usize]) -> Vec<[usize; 3]> {
    let mut seen = HashSet::new();
    let mut out = vec![];
    for t in idx.chunks_exact(3) {
        let mut k = [t[0], t[1], t[2]];
        k.sort_unstable();
        if seen.insert(k) {
            out.push([t[0], t[1], t[2]]);
        }
    }
    out
}

fn body_from_vrm(path: &str) -> R<Body> {
    let data = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let g = Glb::parse(&data).map_err(|e| format!("{path}: {e}"))?;
    let mut best: Option<(usize, usize, usize)> = None; // (idx count, pos accessor, idx accessor)
    for p in g.all_prims().iter().filter(|p| p.material.contains("Body_00_SKIN")) {
        let (Some(pa), Some(ia)) = (g.attr(p, "POSITION"), g.prim_json(p)["indices"].as_u64().map(|v| v as usize)) else { continue };
        let c = g.accessor_info(ia)?.count;
        if best.map_or(true, |b| c > b.0) {
            best = Some((c, pa, ia));
        }
    }
    let (_, pa, ia) = best.ok_or(format!("{path}: no Body_00_SKIN primitive"))?;
    let (p, _) = g.read_f64(pa)?;
    let (i, _) = g.read_f64(ia)?;
    let pos: Vec<V3> = p.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    let idx: Vec<usize> = i.iter().map(|&x| x as usize).collect();
    if idx.len() % 3 != 0 || idx.iter().any(|&x| x >= pos.len()) {
        return Err(format!("{path}: bad body indices"));
    }
    Ok(Body { pos, tris: idx.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect() })
}

fn body_from_json(path: &str, v: &Value) -> R<Body> {
    let pos = pos_of(&v["pos"], path)?;
    let idx = idx_of(&v["idx"], pos.len(), path)?;
    Ok(Body { pos, tris: idx.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect() })
}

pub fn run_posed(dump: &Value, cx: f64, cz: f64, ring_size: usize) -> R<Value> {
    if ring_size == 0 {
        return Err("ring-size must be >= 1".into());
    }
    let bm = mesh_of_kind(dump, "body")?;
    let sm = mesh_of_kind(dump, "skirt")?;
    let bpos = pos_of(&bm["pos"], "body")?;
    let tris = dedup_tris(&idx_of(&bm["idx"], bpos.len(), "body")?);
    let skirt = pos_of(&sm["pos"], "skirt")?;
    let body = Body { pos: bpos, tris };
    let ins = inside_flags(&skirt, &body);
    let (cmin, cp5) = clearance_mm(&skirt, &body.pos);

    let (mut inside, mut front) = (0usize, 0usize);
    let mut rings: BTreeMap<i64, u64> = BTreeMap::new();
    let mut angs: BTreeMap<i64, u64> = BTreeMap::new();
    let (mut rmin, mut rmax, mut ymin, mut ymax) = (usize::MAX, 0usize, f64::INFINITY, f64::NEG_INFINITY);
    for (i, p) in skirt.iter().enumerate() {
        if !ins[i] {
            continue;
        }
        inside += 1;
        let ring = i / ring_size;
        *rings.entry((ring / 6 * 6) as i64).or_default() += 1;
        let ang = (p[0] - cx).atan2(p[2] - cz).to_degrees();
        let k = (((ang + 180.0) / 30.0).floor() * 30.0 - 180.0).clamp(-180.0, 150.0) as i64;
        *angs.entry(k).or_default() += 1;
        if ang.abs() < 60.0 {
            front += 1;
        }
        rmin = rmin.min(ring);
        rmax = rmax.max(ring);
        ymin = ymin.min(p[1]);
        ymax = ymax.max(p[1]);
    }
    let band = |m: BTreeMap<i64, u64>| Value::Object(m.into_iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<Map<_, _>>());
    let deepest = if inside == 0 { Value::Null } else { json!({"ring_min": rmin, "ring_max": rmax, "y_min": r(ymin, 6), "y_max": r(ymax, 6)}) };
    Ok(json!({
        "mode": "posed", "body_tris": body.tris.len(), "skirt_verts": skirt.len(),
        "inside": inside, "front": front,
        "clearance_min_mm": r(cmin, 3), "clearance_p5_mm": r(cp5, 3),
        "ring_bands": band(rings), "angle_bands": band(angs), "deepest": deepest,
        "center": [cx, cz]
    }))
}

pub fn run_rest(dump: &Value, body_path: &str) -> R<Value> {
    let m = dump["meshes"].as_array().and_then(|a| a.first()).ok_or("dump: meshes[0] missing")?;
    let skirt = pos_of(&m["pos"], "skirt")?;
    let body = if body_path.to_lowercase().ends_with(".json") {
        let s = std::fs::read_to_string(body_path).map_err(|e| format!("{body_path}: {e}"))?;
        body_from_json(body_path, &serde_json::from_str(&s).map_err(|e| format!("{body_path}: {e}"))?)?
    } else {
        body_from_vrm(body_path)?
    };
    let inside = inside_flags(&skirt, &body).iter().filter(|&&b| b).count();
    let (cmin, cp5) = clearance_mm(&skirt, &body.pos);
    Ok(json!({
        "mode": "rest", "body_tris": body.tris.len(), "skirt_verts": skirt.len(),
        "inside": inside, "clearance_min_mm": r(cmin, 3), "clearance_p5_mm": r(cp5, 3)
    }))
}
