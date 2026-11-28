use crate::bvh::{Bvh, Tri};
use crate::glb::{Glb, SkinnedPrim};
use crate::math::*;
use rayon::prelude::*;
use serde_json::{json, Value};

pub struct PoseDef {
    pub name: String,
    pub rots: Vec<(String, [f64; 4])>,
}

#[derive(Debug)]
pub enum CheckError {
    Fatal(String),
    Sanity(String),
}

impl From<String> for CheckError {
    fn from(s: String) -> Self {
        CheckError::Fatal(s)
    }
}

pub fn default_poses() -> Vec<PoseDef> {
    let p = |n: &str, r: &[(&str, [f64; 4])]| PoseDef { name: n.into(), rots: r.iter().map(|(k, v)| (k.to_string(), *v)).collect() };
    let x = |d: f64| [1.0, 0.0, 0.0, d];
    vec![
        p("rest", &[]),
        p("spine_bend", &[("J_Bip_C_Spine", x(20.0)), ("J_Bip_C_Chest", x(10.0))]),
        p("hips_twist", &[("J_Bip_C_Hips", [0.0, 1.0, 0.0, 30.0])]),
        p("leg_raise_L", &[("J_Bip_L_UpperLeg", x(-50.0)), ("J_Bip_L_LowerLeg", x(25.0))]),
        p("leg_raise_L_deep", &[("J_Bip_L_UpperLeg", x(-80.0)), ("J_Bip_L_LowerLeg", x(40.0))]),
    ]
}

pub fn parse_poses(v: &Value) -> Result<Vec<PoseDef>, String> {
    let o = v.as_object().ok_or("poses.json must be an object")?;
    o.iter()
        .map(|(name, rots)| {
            let rots = rots.as_object().ok_or(format!("pose {name}: object expected"))?;
            let rots = rots
                .iter()
                .map(|(node, a)| {
                    let a: Vec<f64> = a.as_array().ok_or(format!("pose {name}/{node}: array expected"))?.iter().filter_map(|x| x.as_f64()).collect();
                    if a.len() != 4 {
                        return Err(format!("pose {name}/{node}: [x,y,z,deg] expected"));
                    }
                    Ok((node.clone(), [a[0], a[1], a[2], a[3]]))
                })
                .collect::<Result<Vec<_>, String>>()?;
            Ok(PoseDef { name: name.clone(), rots })
        })
        .collect()
}

fn finite(x: f64) -> f64 {
    if x.is_finite() { x } else { 0.0 }
}

pub fn run(model: &str, glb: &Glb, garment: &str, body: &str, poses: &[PoseDef]) -> Result<Value, CheckError> {
    let gref = glb.find_prim(garment).ok_or(format!("no primitive with material containing '{garment}'"))?;
    let bref = glb.find_prim(body).ok_or(format!("no primitive with material containing '{body}'"))?;
    let (g, b) = (SkinnedPrim::load(glb, &gref)?, SkinnedPrim::load(glb, &bref)?);
    let scene = glb.scene();

    // Sanity gate
    let w0 = scene.world(&[]);
    let sk = b.skin(&w0);
    let maxd = sk.iter().zip(&b.pos).map(|(a, p)| ((a[0] - p[0]).powi(2) + (a[1] - p[1]).powi(2) + (a[2] - p[2]).powi(2)).sqrt()).fold(0.0, f64::max);
    if maxd >= 1e-3 {
        return Err(CheckError::Sanity(format!("sanity gate failed: identity skinning displaces body by {:.3} mm (limit 1 mm)", maxd * 1000.0)));
    }

    let resolved: Vec<Vec<(usize, Quat)>> = poses
        .iter()
        .map(|p| {
            p.rots
                .iter()
                .map(|(n, a)| {
                    let i = scene.node_by_name(n).ok_or(format!("pose {}: node '{n}' not found", p.name))?;
                    Ok((i, axis_angle([a[0], a[1], a[2]], a[3])))
                })
                .collect::<Result<Vec<_>, String>>()
        })
        .collect::<Result<_, _>>()?;
    if b.tris.is_empty() {
        return Err("body has no triangles".to_string().into());
    }

    let results: Vec<Value> = resolved
        .par_iter()
        .map(|ov| {
            let w = scene.world(ov);
            let bp = b.skin(&w);
            let tris: Vec<Tri> = b.tris.iter().map(|t| [bp[t[0]], bp[t[1]], bp[t[2]]]).collect();
            let bvh = Bvh::new(tris);
            let gp = g.skin(&w);
            let per: Vec<(f64, bool)> = gp
                .par_iter()
                .map(|&p| (bvh.dist(p), bvh.ray_count(p, 0) % 2 == 1 && bvh.ray_count(p, 2) % 2 == 1))
                .collect();
            let (mut deepest, mut clear, mut idx) = (0.0f64, f64::INFINITY, vec![]);
            for (i, &(d, inside)) in per.iter().enumerate() {
                if inside {
                    idx.push(i);
                    deepest = deepest.max(d);
                } else {
                    clear = clear.min(d);
                }
            }
            json!({"inside_count": idx.len(), "deepest_mm": finite(deepest * 1000.0),
                   "min_clearance_mm": if clear.is_finite() { json!(clear * 1000.0) } else { Value::Null }, "inside_indices": idx})
        })
        .collect();

    let mut out = serde_json::Map::new();
    for (p, r) in poses.iter().zip(results) {
        out.insert(p.name.clone(), r);
    }
    Ok(json!({"model": model, "garment": gref.material, "poses": out}))
}
