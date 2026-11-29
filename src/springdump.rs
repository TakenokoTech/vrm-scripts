//! `vrm-spring dump-rest|dump-posed|dump-play`: offline reproduction of the browser measurement
//! (three-vrm normalized->raw humanoid propagation, springBone update, skinned vertex dump).
//! See SPRING-MEASURE-SPEC.md.
use crate::glb::{Glb, SkinnedPrim};
use crate::math::*;
use crate::spring::{inv_affine, Model, Sim};
use serde_json::{json, Value};

type R<T> = Result<T, String>;

const DT: f64 = 1.0 / 60.0;

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Rest,
    Posed,
    Play,
}

fn conj(q: Quat) -> Quat { [-q[0], -q[1], -q[2], q[3]] }

/// JS `Math.round(x * 1e5) / 1e5`, with -0 normalized to 0 (JSON.stringify prints "0").
fn r5(x: f64) -> f64 {
    let v = (x * 1e5 + 0.5).floor() / 1e5;
    if v == 0.0 { 0.0 } else { v }
}

struct Humanoid {
    nodes: Vec<usize>,
    names: Vec<String>,
    rest_q: Vec<Quat>,
    parent_rot: Vec<Quat>,
    nq: Vec<Quat>,
    hips: Option<usize>,
    hips_pos: V3,
}

impl Humanoid {
    /// `sim` must hold the rest world matrices (three-vrm builds the normalized rig at load time).
    fn new(m: &Model, sim: &Sim) -> Humanoid {
        let (mut nodes, mut names, mut rest_q, mut parent_rot) = (vec![], vec![], vec![], vec![]);
        for (name, n) in &m.human {
            nodes.push(*n);
            names.push(name.clone());
            rest_q.push(m.q[*n]);
            parent_rot.push(m.parent[*n].map(|p| decompose(&sim.world[p]).1).unwrap_or([0.0, 0.0, 0.0, 1.0]));
        }
        let hips = names.iter().position(|n| n == "hips");
        let hips_pos = hips.map(|h| { let w = &sim.world[nodes[h]]; [w[0][3], w[1][3], w[2][3]] }).unwrap_or([0.0; 3]);
        let nq = vec![[0.0, 0.0, 0.0, 1.0]; nodes.len()];
        Humanoid { nodes, names, rest_q, parent_rot, nq, hips, hips_pos }
    }

    /// posesettle.html applyPose: overwrite the listed normalized bones + hips position, then update world matrices.
    fn apply_pose(&mut self, pose: &Value, sim: &mut Sim) -> R<()> {
        let bones = pose["bones"].as_object().ok_or("pose: `bones` object missing")?;
        for (k, v) in bones {
            let a = v.as_array().filter(|a| a.len() == 4).ok_or(format!("pose: bones.{k} must be [x,y,z,w]"))?;
            let mut q = [0.0; 4];
            for i in 0..4 { q[i] = a[i].as_f64().ok_or(format!("pose: bones.{k} has a non-number"))?; }
            match self.names.iter().position(|n| n == k) {
                Some(i) => self.nq[i] = q,
                None => eprintln!("warning: pose bone '{k}' is not in the model's humanoid; skipped"),
            }
        }
        let h = pose["hipsPos"].as_array().filter(|a| a.len() == 3).ok_or("pose: `hipsPos` must be [x,y,z]")?;
        for i in 0..3 { self.hips_pos[i] = h[i].as_f64().ok_or("pose: hipsPos has a non-number")?; }
        sim.update_all();
        Ok(())
    }

    /// VRMHumanoidRig.update (three-vrm-core 3.3.1)
    fn update(&self, m: &Model, sim: &mut Sim) {
        for i in 0..self.nodes.len() {
            let n = self.nodes[i];
            let p = self.parent_rot[i];
            sim.q[n] = qmul(qmul(conj(p), qmul(self.nq[i], p)), self.rest_q[i]);
            if Some(i) == self.hips {
                let mut chain = vec![];
                let mut h = m.parent[n];
                while let Some(x) = h { chain.push(x); h = m.parent[x]; }
                for &a in chain.iter().rev() {
                    let w = mul(&sim.pworld(a), &sim.local(a));
                    sim.world[a] = w;
                }
                let pw = m.parent[n].map(|p| sim.world[p]).unwrap_or_else(ident);
                sim.t[n] = xform(&inv_affine(&pw), self.hips_pos);
            }
        }
    }
}

fn sanitize(name: &str) -> String {
    name.chars().filter(|c| !"[]\\.:/".contains(*c)).map(|c| if c.is_whitespace() { '_' } else { c }).collect()
}

struct MeshOut {
    name: String,
    materials: Vec<String>,
    kind: &'static str,
    prim: SkinnedPrim,
    bind: Mat4,
}

fn collect_meshes(g: &Glb, m: &Model, rest_world: &[Mat4], mode: Mode) -> R<Vec<MeshOut>> {
    let j = &g.json;
    let prims = g.all_prims();
    let mut order = vec![];
    fn dfs(i: usize, m: &Model, o: &mut Vec<usize>) { o.push(i); for &c in &m.children[i] { dfs(c, m, o); } }
    let scene = j["scene"].as_u64().unwrap_or(0) as usize;
    let roots: Vec<usize> = match j["scenes"][scene]["nodes"].as_array() {
        Some(a) => a.iter().filter_map(|v| v.as_u64()).map(|v| v as usize).collect(),
        None => (0..m.names.len()).filter(|&i| m.parent[i].is_none()).collect(),
    };
    for r in roots { dfs(r, m, &mut order); }
    let mut out = vec![];
    for n in order {
        for (k, r) in prims.iter().filter(|r| r.node == n && r.skin.is_some()).enumerate() {
            let mut mats = vec![];
            let mut outline = false;
            if let Some(mi) = r.material_idx {
                mats.push(r.material.clone());
                let mt = &j["materials"][mi]["extensions"]["VRMC_materials_mtoon"];
                outline = mt["outlineWidthMode"].as_str().map_or(false, |s| s != "none") && mt["outlineWidthFactor"].as_f64().map_or(false, |w| w > 0.0);
                if outline { mats.push(format!("{} (Outline)", r.material)); }
            }
            let _ = outline;
            let skirt = mats.iter().any(|s| s.to_lowercase().contains("skirt"));
            let body = mats.iter().any(|s| s.contains("Body_00_SKIN"));
            let kind = if skirt { "skirt" } else if body { "body" } else { continue };
            if mode == Mode::Rest && kind != "skirt" { continue; }
            let base = sanitize(j["meshes"][r.mesh]["name"].as_str().filter(|s| !s.is_empty()).unwrap_or(&format!("mesh_{}", r.mesh)));
            let name = if k == 0 { base } else { format!("{base}_{k}") };
            let prim = SkinnedPrim::load(g, r)?;
            out.push(MeshOut { name, materials: mats, kind, prim, bind: rest_world[r.node] });
        }
    }
    Ok(out)
}

pub struct Opts<'a> {
    pub model_arg: &'a str,
    pub steps: usize,
    pub pose: Option<&'a Value>,
    pub play: Option<&'a Value>,
}

pub fn run(mode: Mode, o: &Opts) -> R<Value> {
    let d = std::fs::read(o.model_arg).map_err(|e| format!("{}: {e}", o.model_arg))?;
    let g = Glb::parse(&d)?;
    let m = Model::from_glb(&g)?;
    for w in &m.warnings { eprintln!("warning: {w}"); }
    let mut sim = Sim::new(&m, &[])?;
    let rest_world = sim.world.clone();
    let mut hum = Humanoid::new(&m, &sim);
    match mode {
        Mode::Rest => {
            for _ in 0..o.steps { hum.update(&m, &mut sim); sim.step(DT, true, false); }
        }
        Mode::Posed => {
            hum.apply_pose(o.pose.ok_or("dump-posed needs --pose")?, &mut sim)?;
            for _ in 0..o.steps { hum.update(&m, &mut sim); sim.step(DT, true, false); }
        }
        Mode::Play => {
            let frames = o.play.ok_or("dump-play needs --play")?["frames"].as_array().ok_or("play: `frames` array missing")?;
            for f in frames {
                hum.apply_pose(f, &mut sim)?;
                hum.update(&m, &mut sim);
                sim.step(DT, true, false);
            }
        }
    }
    let world = sim.full_world();
    let meshes = collect_meshes(&g, &m, &rest_world, mode)?;
    let mut mj = vec![];
    for me in &meshes {
        let bind_inv = inv_affine(&me.bind);
        let pos = if me.prim.is_skinned() { me.prim.skin_three(&world, &me.bind, &bind_inv, &world[me.prim.node]) } else { me.prim.pos.iter().map(|&p| xform(&world[me.prim.node], p)).collect() };
        let pos: Vec<Value> = pos.iter().map(|p| json!([r5(p[0]), r5(p[1]), r5(p[2])])).collect();
        let mut e = serde_json::Map::new();
        e.insert("mesh".into(), json!(me.name));
        e.insert("materials".into(), json!(me.materials));
        if mode != Mode::Rest { e.insert("kind".into(), json!(me.kind)); }
        e.insert("pos".into(), Value::Array(pos));
        if mode != Mode::Rest {
            let idx = if me.kind == "body" { Value::Array(me.prim.tris.iter().flatten().map(|&i| json!(i)).collect()) } else { Value::Null };
            e.insert("idx".into(), idx);
        }
        mj.push(Value::Object(e));
    }
    let mut joints = vec![];
    for sp in &m.springs {
        for w in sp.joints.windows(2) {
            let n = w[0].0;
            if m.names[n].contains("Skirt") {
                let wm = &world[n];
                joints.push(json!({"name": m.names[n], "pos": [wm[0][3], wm[1][3], wm[2][3]]}));
            }
        }
    }
    Ok(json!({"model": o.model_arg, "steps": o.steps, "meshes": mj, "joints": joints}))
}
