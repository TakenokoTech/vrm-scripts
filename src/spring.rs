//! springBone offline simulation matching @pixiv/three-vrm-springbone 3.x
//! (VRMSpringBoneManager.update / VRMSpringBoneJoint.update), plus trajectory metrics,
//! batch evaluation and inverse fitting. See SPRING-SIM-SPEC.md.
use crate::glb::Glb;
use crate::math::*;
use rayon::prelude::*;
use serde_json::{json, Value};

type R<T> = Result<T, String>;

// ---------- small vector helpers ----------
fn add(a: V3, b: V3) -> V3 { [a[0] + b[0], a[1] + b[1], a[2] + b[2]] }
fn sub(a: V3, b: V3) -> V3 { [a[0] - b[0], a[1] - b[1], a[2] - b[2]] }
fn scl(a: V3, k: f64) -> V3 { [a[0] * k, a[1] * k, a[2] * k] }
fn dot(a: V3, b: V3) -> f64 { a[0] * b[0] + a[1] * b[1] + a[2] * b[2] }
fn cross(a: V3, b: V3) -> V3 { [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]] }
fn len(a: V3) -> f64 { dot(a, a).sqrt() }
/// three.js Vector3.normalize: divides by (length || 1)
fn nrm(a: V3) -> V3 { let l = len(a); scl(a, 1.0 / if l == 0.0 { 1.0 } else { l }) }
fn pos(m: &Mat4) -> V3 { [m[0][3], m[1][3], m[2][3]] }
/// three.js transformDirection: upper-left 3x3, normalized
fn xdir(m: &Mat4, d: V3) -> V3 {
    nrm([
        m[0][0] * d[0] + m[0][1] * d[1] + m[0][2] * d[2],
        m[1][0] * d[0] + m[1][1] * d[1] + m[1][2] * d[2],
        m[2][0] * d[0] + m[2][1] * d[1] + m[2][2] * d[2],
    ])
}
pub(crate) fn inv_affine(m: &Mat4) -> Mat4 {
    let a = [[m[0][0], m[0][1], m[0][2]], [m[1][0], m[1][1], m[1][2]], [m[2][0], m[2][1], m[2][2]]];
    let det = a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1]) - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);
    let id = if det == 0.0 { 0.0 } else { 1.0 / det };
    let mut r = ident();
    r[0][0] = (a[1][1] * a[2][2] - a[1][2] * a[2][1]) * id;
    r[0][1] = (a[0][2] * a[2][1] - a[0][1] * a[2][2]) * id;
    r[0][2] = (a[0][1] * a[1][2] - a[0][2] * a[1][1]) * id;
    r[1][0] = (a[1][2] * a[2][0] - a[1][0] * a[2][2]) * id;
    r[1][1] = (a[0][0] * a[2][2] - a[0][2] * a[2][0]) * id;
    r[1][2] = (a[0][2] * a[1][0] - a[0][0] * a[1][2]) * id;
    r[2][0] = (a[1][0] * a[2][1] - a[1][1] * a[2][0]) * id;
    r[2][1] = (a[0][1] * a[2][0] - a[0][0] * a[2][1]) * id;
    r[2][2] = (a[0][0] * a[1][1] - a[0][1] * a[1][0]) * id;
    let t = [m[0][3], m[1][3], m[2][3]];
    for i in 0..3 {
        r[i][3] = -(r[i][0] * t[0] + r[i][1] * t[1] + r[i][2] * t[2]);
    }
    r
}
/// three.js Quaternion.setFromUnitVectors
fn quat_from_unit_vectors(a: V3, b: V3) -> Quat {
    let mut r = dot(a, b) + 1.0;
    let q = if r < 1e-8 {
        r = 0.0;
        if a[0].abs() > a[2].abs() { [-a[1], a[0], 0.0, r] } else { [0.0, -a[2], a[1], r] }
    } else {
        let c = cross(a, b);
        [c[0], c[1], c[2], r]
    };
    let l = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if l == 0.0 { [0.0, 0.0, 0.0, 1.0] } else { [q[0] / l, q[1] / l, q[2] / l, q[3] / l] }
}
fn axis_rot(axis: usize, rad: f64) -> Quat {
    let mut q = [0.0, 0.0, 0.0, (rad * 0.5).cos()];
    q[axis] = (rad * 0.5).sin();
    q
}

// ---------- model ----------
#[derive(Clone)]
pub struct Settings {
    pub hit_radius: f64,
    pub stiffness: f64,
    pub gravity_power: f64,
    pub gravity_dir: V3,
    pub drag: f64,
}

#[derive(Clone)]
pub struct Spring {
    pub name: String,
    pub joints: Vec<(usize, Settings)>, // (node, settings) ; settings of joint i drive bone i with child i+1
    pub groups: Vec<usize>,
    pub center: usize,
}

pub(crate) struct Collider {
    node: usize,
    offset: V3,
    radius: f64,
    /// capsule tail (collider-local); `None` for a sphere
    tail: Option<V3>,
    inside: bool,
}

pub struct Model {
    pub name: String,
    pub warnings: Vec<String>,
    pub(crate) names: Vec<String>,
    pub(crate) parent: Vec<Option<usize>>,
    pub(crate) children: Vec<Vec<usize>>,
    pub(crate) t: Vec<V3>,
    pub(crate) q: Vec<Quat>,
    pub(crate) s: Vec<V3>,
    pub(crate) order: Vec<usize>,
    pub(crate) human: Vec<(String, usize)>,
    pub springs: Vec<Spring>,
    colliders: Vec<Collider>,
    groups: Vec<Vec<usize>>,
}

fn f3(v: Option<&Value>, d: V3) -> R<V3> {
    match v.and_then(|v| v.as_array()) {
        Some(a) if a.len() == 3 => Ok([a[0].as_f64().ok_or("number expected")?, a[1].as_f64().ok_or("number expected")?, a[2].as_f64().ok_or("number expected")?]),
        Some(_) => Err("vec3 expected".into()),
        None => Ok(d),
    }
}

impl Model {
    pub fn load(path: &std::path::Path) -> R<Model> {
        let d = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut m = Model::from_glb(&Glb::parse(&d)?)?;
        m.name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(m)
    }

    pub fn from_glb(g: &Glb) -> R<Model> {
        let j = &g.json;
        let nodes = j["nodes"].as_array().ok_or("no nodes")?;
        let n = nodes.len();
        let (mut names, mut parent, mut children) = (vec![], vec![None; n], vec![vec![]; n]);
        let (mut t, mut q, mut s) = (vec![], vec![], vec![]);
        for (i, nd) in nodes.iter().enumerate() {
            names.push(nd["name"].as_str().unwrap_or("").to_string());
            if let Some(m) = nd.get("matrix").and_then(|m| m.as_array()) {
                let mut a = [0.0; 16];
                for (k, v) in m.iter().take(16).enumerate() { a[k] = v.as_f64().unwrap_or(0.0); }
                let (tt, qq, ss) = decompose(&from_gltf_matrix(&a));
                t.push(tt); q.push(qq); s.push(ss);
            } else {
                t.push(f3(nd.get("translation"), [0.0; 3])?);
                let qq = nd.get("rotation").and_then(|r| r.as_array()).map(|r| [0, 1, 2, 3].map(|k| r[k].as_f64().unwrap_or(0.0))).unwrap_or([0.0, 0.0, 0.0, 1.0]);
                q.push(qq);
                s.push(f3(nd.get("scale"), [1.0; 3])?);
            }
            for c in nd.get("children").and_then(|c| c.as_array()).into_iter().flatten() {
                let c = c.as_u64().ok_or("child index")? as usize;
                if c >= n { return Err("child index out of range".into()); }
                children[i].push(c);
                parent[c] = Some(i);
            }
        }
        let mut order = vec![];
        fn dfs(i: usize, ch: &[Vec<usize>], o: &mut Vec<usize>) { o.push(i); for &c in &ch[i] { dfs(c, ch, o); } }
        for i in 0..n { if parent[i].is_none() { dfs(i, &children, &mut order); } }
        if order.len() != n { return Err("node graph has a cycle".into()); }

        let mut human = vec![];
        if let Some(hb) = j["extensions"]["VRMC_vrm"]["humanoid"]["humanBones"].as_object() {
            for (k, v) in hb { if let Some(nn) = v["node"].as_u64() { human.push((k.clone(), nn as usize)); } }
        }

        let ext = &j["extensions"]["VRMC_springBone"];
        if ext.is_null() { return Err("VRMC_springBone not found (VRM 1.0 only)".into()); }
        let mut colliders = vec![];
        let mut warnings = vec![];
        for (ci, c) in ext["colliders"].as_array().into_iter().flatten().enumerate() {
            let node = c["node"].as_u64().ok_or("collider.node")? as usize;
            // three-vrm 3.3.1: the extended-collider shape wins when present (specVersion "1.0"); the plain shape
            // is used otherwise, and `inside` is only ever read from the extended shape (plain shapes are
            // always "outside"). A stray `inside` on a plain shape is ignored like the runtime does.
            let xe = c["extensions"].get("VRMC_springBone_extended_collider").filter(|x| x["specVersion"].as_str() == Some("1.0"));
            let sh = xe.map(|x| &x["shape"]).unwrap_or(&c["shape"]);
            if sh.get("plane").is_some() {
                return Err(format!("collider {ci}: plane colliders are unsupported"));
            }
            let (body, is_cap) = match (sh.get("sphere"), sh.get("capsule")) {
                (Some(b), _) => (b, false),
                (None, Some(b)) => (b, true),
                _ => return Err(format!("collider {ci}: no valid shape (sphere/capsule)")),
            };
            if xe.is_none() && body.get("inside").is_some() {
                warnings.push(format!("collider {ci}: `inside` on a plain {} shape is ignored (three-vrm only reads it from VRMC_springBone_extended_collider)", if is_cap { "capsule" } else { "sphere" }));
            }
            colliders.push(Collider {
                node,
                offset: f3(body.get("offset"), [0.0; 3])?,
                radius: body["radius"].as_f64().unwrap_or(0.0),
                tail: if is_cap { Some(f3(body.get("tail"), [0.0; 3])?) } else { None },
                inside: xe.is_some() && body["inside"].as_bool().unwrap_or(false),
            });
        }
        let mut groups = vec![];
        for g in ext["colliderGroups"].as_array().into_iter().flatten() {
            let mut v = vec![];
            for c in g["colliders"].as_array().into_iter().flatten() {
                let c = c.as_u64().ok_or("colliderGroup.colliders")? as usize;
                if c >= colliders.len() { return Err("collider index out of range".into()); }
                v.push(c);
            }
            groups.push(v);
        }
        let mut springs = vec![];
        for (si, sp) in ext["springs"].as_array().into_iter().flatten().enumerate() {
            let center = sp.get("center").and_then(|c| c.as_u64()).ok_or(format!("spring {si}: center unset (unsupported)"))? as usize;
            if center >= n { return Err(format!("spring {si}: center out of range")); }
            let mut joints = vec![];
            for jt in sp["joints"].as_array().into_iter().flatten() {
                if jt["extensions"].get("VRMC_springBone_limit").is_some() {
                    return Err(format!("spring {si}: VRMC_springBone_limit unsupported"));
                }
                let node = jt["node"].as_u64().ok_or("joint.node")? as usize;
                if node >= n { return Err("joint node out of range".into()); }
                joints.push((node, Settings {
                    hit_radius: jt["hitRadius"].as_f64().unwrap_or(0.0),
                    stiffness: jt["stiffness"].as_f64().unwrap_or(1.0),
                    gravity_power: jt["gravityPower"].as_f64().unwrap_or(0.0),
                    gravity_dir: f3(jt.get("gravityDir"), [0.0, -1.0, 0.0])?,
                    drag: jt["dragForce"].as_f64().unwrap_or(0.4), // three-vrm: undefined -> 0.4
                }));
            }
            let mut gs = vec![];
            for gi in sp["colliderGroups"].as_array().into_iter().flatten() {
                let gi = gi.as_u64().ok_or("spring.colliderGroups")? as usize;
                if gi >= groups.len() { return Err("colliderGroup index out of range".into()); }
                gs.push(gi);
            }
            springs.push(Spring { name: sp["name"].as_str().unwrap_or("").to_string(), joints, groups: gs, center });
        }
        Ok(Model { name: String::new(), warnings, names, parent, children, t, q, s, order, human, springs, colliders, groups })
    }

    pub fn node_index(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n == name).or_else(|| self.human.iter().find(|(k, _)| k == name).map(|(_, i)| *i))
    }

    fn root_name(&self, sp: &Spring) -> &str { sp.joints.first().map(|j| self.names[j.0].as_str()).unwrap_or("") }
}

// ---------- job ----------
#[derive(Clone, Debug)]
pub struct Override {
    pub match_: String,
    pub stiffness_scale: f64,
    pub drag: f64,
    pub gravity: f64,
}

#[derive(Clone)]
struct MotionEntry {
    node: usize,
    axis: usize,
    keys: Vec<(f64, f64)>,
}

impl MotionEntry {
    fn at(&self, t: f64) -> f64 {
        let k = &self.keys;
        if k.is_empty() { return 0.0; }
        if t <= k[0].0 { return k[0].1; }
        for w in k.windows(2) {
            if t <= w[1].0 {
                let u = if w[1].0 > w[0].0 { (t - w[0].0) / (w[1].0 - w[0].0) } else { 1.0 };
                return w[0].1 + (w[1].1 - w[0].1) * u;
            }
        }
        k[k.len() - 1].1
    }
}

#[derive(Clone)]
pub struct Job {
    pub dt: f64,
    pub steps: usize,
    pub record_every: usize,
    pub match_: String,
    /// record the leaf child node of each chain too (three-vrm `joints` are the bones only)
    pub include_end: bool,
    /// true (default): motion is a rotation of the normalized (world-aligned) humanoid rig, as three-vrm maps it onto the raw
    /// bone: raw = P^-1 * delta * P * rest (P = parent's rest world rotation). false (`motion_frame: "local"`): raw = rest * delta
    pub motion_parent_frame: bool,
    /// true: refresh every node's world matrix before the joints update (default: three-vrm's ancestors-only refresh)
    pub full_world_first: bool,
    motion: Vec<MotionEntry>,
    pub overrides: Vec<Override>,
}

pub fn parse_overrides(v: &Value) -> R<Vec<Override>> {
    let mut out = vec![];
    for o in v.as_array().into_iter().flatten() {
        out.push(Override {
            match_: o["match"].as_str().ok_or("override.match")?.to_string(),
            stiffness_scale: o["stiffness_scale"].as_f64().unwrap_or(1.0),
            drag: o["drag"].as_f64().ok_or("override.drag")?,
            gravity: o["gravity"].as_f64().ok_or("override.gravity")?,
        });
    }
    Ok(out)
}

impl Job {
    pub fn parse(v: &Value, m: &Model) -> R<Job> {
        let mut motion = vec![];
        for e in v["motion"].as_array().into_iter().flatten() {
            let bone = e["bone"].as_str().ok_or("motion.bone")?;
            let node = m.node_index(bone).ok_or(format!("motion bone not found: {bone}"))?;
            let axis = match e["axis"].as_str().unwrap_or("") { "x" => 0, "y" => 1, "z" => 2, a => return Err(format!("motion axis must be x/y/z, got '{a}'")) };
            let mut keys = vec![];
            for k in e["keys"].as_array().ok_or("motion.keys")? {
                keys.push((k[0].as_f64().ok_or("key time")?, k[1].as_f64().ok_or("key value")?));
            }
            if keys.windows(2).any(|w| w[1].0 < w[0].0) { return Err("motion keys must be time-sorted".into()); }
            motion.push(MotionEntry { node, axis, keys });
        }
        let job = Job {
            dt: v["dt"].as_f64().unwrap_or(1.0 / 60.0),
            steps: v["steps"].as_u64().ok_or("job.steps")? as usize,
            record_every: v["record_every"].as_u64().unwrap_or(1).max(1) as usize,
            match_: v["match"].as_str().ok_or("job.match")?.to_string(),
            include_end: v["include_end"].as_bool().unwrap_or(false),
            motion_parent_frame: v["motion_frame"].as_str() != Some("local"),
            full_world_first: v["world_update"].as_str() == Some("full"),
            motion,
            overrides: parse_overrides(&v["overrides"])?,
        };
        if !(job.dt > 0.0) { return Err("dt must be > 0".into()); }
        Ok(job)
    }
}

// ---------- simulation ----------
struct JointRt {
    bone: usize,
    child: usize,
    set: Settings,
    groups: Vec<usize>,
    center: usize,
    init_local: Mat4,
    init_rot: Quat,
    axis: V3,
    cur: V3,
    prev: V3,
}

/// three-vrm VRMSpringBoneColliderShape{Sphere,Capsule}.calculateCollision: (signed distance, push direction).
/// The direction is only meaningful when the distance is negative.
pub(crate) fn shape_collision(c: &Collider, w: &Mat4, tail: V3, hit_radius: f64) -> (f64, V3) {
    let cp = xform(w, c.offset);
    let mut d = sub(tail, cp);
    if let Some(tl) = c.tail {
        let v = sub(xform(w, tl), cp);
        let (lsq, dt) = (dot(v, v), dot(v, d));
        if dt <= 0.0 {
        } else if lsq <= dt {
            d = sub(d, v);
        } else {
            d = sub(d, scl(v, dt / lsq));
        }
    }
    let l = len(d);
    let dist = if c.inside { c.radius - hit_radius - l } else { l - hit_radius - c.radius };
    let mut dir = scl(d, 1.0 / l);
    if c.inside { dir = scl(dir, -1.0); }
    (dist, dir)
}

pub struct Sim<'a> {
    m: &'a Model,
    pub(crate) world: Vec<Mat4>,
    pub(crate) q: Vec<Quat>,
    pub(crate) t: Vec<V3>,
    joints: Vec<JointRt>,
    is_bone: Vec<bool>,
    parent_rot: Vec<Quat>,
}

impl<'a> Sim<'a> {
    pub(crate) fn local(&self, i: usize) -> Mat4 { from_trs(self.t[i], self.q[i], self.m.s[i]) }
    pub(crate) fn pworld(&self, i: usize) -> Mat4 { self.m.parent[i].map(|p| self.world[p]).unwrap_or_else(ident) }

    pub(crate) fn update_all(&mut self) {
        for &i in &self.m.order {
            let l = self.local(i);
            self.world[i] = mul(&self.pworld(i), &l);
        }
    }

    fn refresh_children(&mut self, node: usize) {
        for ci in 0..self.m.children[node].len() {
            let c = self.m.children[node][ci];
            if self.is_bone[c] { continue; }
            let l = self.local(c);
            self.world[c] = mul(&self.world[node], &l);
            self.refresh_children(c);
        }
    }

    /// Springs with `overrides` applied; sorted like VRMSpringBoneManager._sortJoints.
    pub fn new(m: &'a Model, overrides: &[Override]) -> R<Sim<'a>> {
        let n = m.names.len();
        let mut sim = Sim { m, world: vec![ident(); n], q: m.q.clone(), t: m.t.clone(), joints: vec![], is_bone: vec![false; n], parent_rot: vec![[0.0, 0.0, 0.0, 1.0]; n] };
        sim.update_all();
        for i in 0..n { if let Some(p) = m.parent[i] { sim.parent_rot[i] = decompose(&sim.world[p]).1; } }
        let mut raw: Vec<JointRt> = vec![];
        for sp in &m.springs {
            let ov: Vec<&Override> = overrides.iter().filter(|o| m.root_name(sp).contains(&o.match_)).collect();
            for w in sp.joints.windows(2) {
                let (bone, set) = (w[0].0, &w[0].1);
                let child = w[1].0;
                let mut set = set.clone();
                for o in &ov {
                    set.stiffness *= o.stiffness_scale;
                    set.drag = o.drag;
                    set.gravity_power = o.gravity;
                }
                let cp = m.t[child];
                if len(cp) == 0.0 { return Err(format!("joint '{}' has zero-length child offset", m.names[bone])); }
                raw.push(JointRt {
                    bone, child, set, groups: sp.groups.clone(), center: sp.center,
                    init_local: sim.local(bone), init_rot: m.q[bone], axis: nrm(cp), cur: [0.0; 3], prev: [0.0; 3],
                });
            }
        }
        for j in &raw { sim.is_bone[j.bone] = true; }
        // dependency sort
        let mut done = vec![false; raw.len()];
        let mut tried = vec![false; raw.len()];
        let mut order = vec![];
        fn insert(i: usize, raw: &[JointRt], m: &Model, tried: &mut Vec<bool>, done: &mut Vec<bool>, order: &mut Vec<usize>) {
            if done[i] || tried[i] { return; }
            tried[i] = true;
            let mut deps: Vec<usize> = vec![];
            if let Some(p) = m.parent[raw[i].bone] { deps.push(p); }
            for &g in &raw[i].groups { for &c in &m.groups[g] { deps.push(m.colliders[c].node); } }
            for d in deps {
                let mut chain = vec![];
                let mut h = Some(d);
                while let Some(x) = h { chain.push(x); h = m.parent[x]; }
                for &a in chain.iter().rev() {
                    for k in 0..raw.len() { if raw[k].bone == a { insert(k, raw, m, tried, done, order); } }
                }
            }
            order.push(i);
            done[i] = true;
        }
        for i in 0..raw.len() { insert(i, &raw, m, &mut tried, &mut done, &mut order); }
        let mut slots: Vec<Option<JointRt>> = raw.into_iter().map(Some).collect();
        sim.joints = order.into_iter().map(|i| slots[i].take().unwrap()).collect();
        // setInitState
        for k in 0..sim.joints.len() {
            let j = &sim.joints[k];
            let w2c = inv_affine(&sim.world[j.center]);
            let tail = xform(&w2c, xform(&sim.world[j.bone], m.t[j.child]));
            sim.joints[k].cur = tail;
            sim.joints[k].prev = tail;
        }
        Ok(sim)
    }

    fn collide(&self, j: &JointRt, tail: &mut V3, wsp: V3, blen: f64) {
        for &g in &j.groups {
            for &ci in &self.m.groups[g] {
                let c = &self.m.colliders[ci];
                let (dist, dir) = shape_collision(c, &self.world[c.node], *tail, j.set.hit_radius);
                if dist < 0.0 {
                    *tail = add(*tail, scl(dir, -dist));
                    *tail = add(scl(nrm(sub(*tail, wsp)), blen), wsp);
                }
            }
        }
    }

    fn update_joint(&mut self, k: usize, delta: f64) {
        let (bone, child) = (self.joints[k].bone, self.joints[k].child);
        let l = self.local(bone);
        self.world[bone] = mul(&self.pworld(bone), &l);
        let j = &self.joints[k];
        let blen = len(sub(pos(&self.world[bone]), pos(&self.world[child])));
        let wim = mul(&self.pworld(bone), &j.init_local);
        let wimi = inv_affine(&wim);
        let wsp = pos(&self.world[bone]);
        let axis_w = xdir(&wim, j.axis);
        let c2w = self.world[j.center];
        let w2c = inv_affine(&c2w);
        let inertia = scl(sub(j.cur, j.prev), 1.0 - j.set.drag);
        let mut next = xform(&c2w, add(j.cur, inertia));
        next = add(next, scl(axis_w, j.set.stiffness * delta));
        next = add(next, scl(j.set.gravity_dir, j.set.gravity_power * delta));
        next = add(scl(nrm(sub(next, wsp)), blen), wsp);
        self.collide(j, &mut next, wsp, blen);
        let j = &mut self.joints[k];
        j.prev = j.cur;
        j.cur = xform(&w2c, next);
        let (axis, init_rot) = (j.axis, j.init_rot);
        let dir = nrm(xform(&wimi, next));
        self.q[bone] = qmul(init_rot, quat_from_unit_vectors(axis, dir));
        let l = self.local(bone);
        self.world[bone] = mul(&self.pworld(bone), &l);
        self.refresh_children(bone);
    }

    /// three-vrm only refreshes non-spring-bone objects (and what hangs below them) before the joints run;
    /// spring bones and their subtrees keep the matrixWorld from the end of the previous update.
    fn update_ancestors(&mut self) {
        fn go(s: &mut Sim, i: usize) {
            if s.is_bone[i] { return; }
            let l = s.local(i);
            s.world[i] = mul(&s.pworld(i), &l);
            for ci in 0..s.m.children[i].len() { let c = s.m.children[i][ci]; go(s, c); }
        }
        for r in 0..self.m.parent.len() { if self.m.parent[r].is_none() { go(self, r); } }
    }

    pub(crate) fn full_world(&self) -> Vec<Mat4> {
        let mut w = self.world.clone();
        for &i in &self.m.order {
            let l = self.local(i);
            w[i] = mul(&self.m.parent[i].map(|p| w[p]).unwrap_or_else(ident), &l);
        }
        w
    }

    pub(crate) fn step(&mut self, delta: f64, springs: bool, full: bool) {
        if full { self.update_all(); } else { self.update_ancestors(); }
        if springs {
            for k in 0..self.joints.len() { self.update_joint(k, delta); }
        }
    }

    fn apply_motion(&mut self, job: &Job, t: f64) {
        let mut done: Vec<usize> = vec![];
        for e in &job.motion {
            if done.contains(&e.node) { continue; }
            done.push(e.node);
            let mut d = [0.0, 0.0, 0.0, 1.0];
            for x in job.motion.iter().filter(|x| x.node == e.node) { d = qmul(d, axis_rot(x.axis, x.at(t))); }
            let rest = self.m.q[e.node];
            self.q[e.node] = if job.motion_parent_frame {
                let p = self.parent_rot[e.node];
                let pc = [-p[0], -p[1], -p[2], p[3]];
                qmul(qmul(qmul(pc, d), p), rest)
            } else {
                qmul(rest, d)
            };
        }
    }

    fn node_pos(&self, i: usize) -> V3 { pos(&self.world[i]) }
}

pub struct ChainSel {
    /// (chain index, joint nodes incl. the end node)
    pub chains: Vec<(usize, Vec<usize>)>,
}

fn select(m: &Model, matcher: &str) -> R<ChainSel> {
    let chains: Vec<_> = m.springs.iter().enumerate().filter(|(_, s)| m.root_name(s).contains(matcher))
        .map(|(i, s)| (i, s.joints.iter().map(|j| j.0).collect::<Vec<_>>())).collect();
    if chains.is_empty() { return Err(format!("no spring chain matches '{matcher}'")); }
    Ok(ChainSel { chains })
}

pub struct Trace {
    pub frames: Vec<usize>,
    pub positions: Vec<Vec<V3>>, // [frame][joint]
    pub joint_nodes: Vec<usize>,
    /// representative point per step 0..=steps (mean of chain end joints)
    pub rep: Vec<V3>,
}

/// Run the job like the reference harness: for k in 0..=steps { motion(t=k*dt); manager.update(dt);
/// if k % every == 0 { scene.updateMatrixWorld(true); record } }. Frame 0 is therefore k=0 (after one update).
pub fn simulate(m: &Model, job: &Job, overrides: &[Override]) -> R<Trace> {
        let sel = select(m, &job.match_)?;
    let mut sim = Sim::new(m, overrides)?;
    let per_chain: Vec<Vec<usize>> = sel.chains.iter().map(|c| {
        let n = c.1.len();
        c.1[..if job.include_end || n < 2 { n } else { n - 1 }].to_vec()
    }).collect();
    let joint_nodes: Vec<usize> = per_chain.iter().flatten().copied().collect();
    let ends: Vec<usize> = per_chain.iter().map(|c| *c.last().unwrap()).collect();
    let mut tr = Trace { frames: vec![], positions: vec![], joint_nodes: joint_nodes.clone(), rep: vec![] };
    for k in 0..=job.steps {
        sim.apply_motion(job, k as f64 * job.dt);
        sim.step(job.dt, true, job.full_world_first);
        let rec = k % job.record_every == 0;
        let w = sim.full_world();
        let mut a = [0.0; 3];
        for &e in &ends { a = add(a, pos(&w[e])); }
        tr.rep.push(scl(a, 1.0 / ends.len() as f64));
        if rec {
            tr.frames.push(k);
            tr.positions.push(joint_nodes.iter().map(|&i| pos(&w[i])).collect());
            sim.world = w;
        }
    }
    Ok(tr)
}

/// Representative point at the last step with springs disabled (rigid follow of the motion).
fn rigid_final(m: &Model, job: &Job) -> R<V3> {
    let sel = select(m, &job.match_)?;
    let mut sim = Sim::new(m, &[])?;
    sim.apply_motion(job, job.steps as f64 * job.dt);
    let w = sim.full_world();
    let mut a = [0.0; 3];
    for c in &sel.chains { let n = c.1.len(); a = add(a, pos(&w[c.1[if job.include_end || n < 2 { n - 1 } else { n - 2 }]])); }
    Ok(scl(a, 1.0 / sel.chains.len() as f64))
}

// ---------- metrics ----------
pub const METRIC_NAMES: [&str; 4] = ["max_lag_deg", "settle_time_s", "max_disp_m", "sag_m"];

/// Per-model/job constants needed by metrics (independent of the overrides).
pub struct Ctx<'a> {
    pub m: &'a Model,
    pub job: &'a Job,
    rigid_end: V3,
    pivot: V3,
    axis: V3,
    theta: Vec<f64>,
    sign: f64,
}

impl<'a> Ctx<'a> {
    pub fn new(m: &'a Model, job: &'a Job) -> R<Ctx<'a>> {
        let rigid_end = rigid_final(m, job)?;
        let sim = Sim::new(m, &[])?;
        let (mut pivot, mut axis, mut theta, mut sign) = ([0.0; 3], [0.0, 1.0, 0.0], vec![0.0; job.steps + 1], 1.0);
        if let Some(e) = job.motion.first() {
            pivot = sim.node_pos(e.node);
            let mut a = [0.0; 3];
            a[e.axis] = 1.0;
            axis = xdir(&sim.world[e.node], a);
            theta = (0..=job.steps).map(|k| e.at(k as f64 * job.dt)).collect();
            let peak = theta.iter().cloned().fold(0.0, |a: f64, b| if b.abs() > a.abs() { b } else { a });
            if peak < 0.0 { sign = -1.0; }
        }
        Ok(Ctx { m, job, rigid_end, pivot, axis, theta, sign })
    }

    pub fn metrics(&self, tr: &Trace) -> [f64; 4] {
        let rep = &tr.rep;
        let last = rep.len() - 1;
        let proj = |p: V3| { let u = sub(p, self.pivot); sub(u, scl(self.axis, dot(u, self.axis))) };
        let u0 = proj(rep[0]);
        let mut lag = 0.0f64;
        if len(u0) > 1e-9 {
            for (k, p) in rep.iter().enumerate() {
                let u = proj(*p);
                let dphi = dot(self.axis, cross(u0, u)).atan2(dot(u0, u));
                lag = lag.max(self.sign * (self.theta[k] - dphi));
            }
        }
        let amp: Vec<f64> = rep.iter().map(|p| len(sub(*p, rep[last]))).collect();
        let a0 = amp.iter().cloned().fold(0.0, f64::max);
        let settle = match amp.iter().rposition(|a| *a >= 0.05 * a0) {
            Some(k) if a0 > 0.0 => ((k + 1).min(last)) as f64 * self.job.dt,
            _ => 0.0,
        };
        let disp = rep.iter().map(|p| len(sub(*p, rep[0]))).fold(0.0, f64::max);
        let sag = len(sub(rep[last], self.rigid_end));
        [lag.to_degrees(), settle, disp, sag]
    }

    pub fn eval(&self, ov: &[Override]) -> R<[f64; 4]> {
        Ok(self.metrics(&simulate(self.m, self.job, ov)?))
    }
}

fn r5(x: f64) -> f64 { (x * 1e5).round() / 1e5 }
fn metrics_json(mt: &[f64; 4]) -> Value {
    json!({"max_lag_deg": mt[0], "settle_time_s": mt[1], "max_disp_m": mt[2], "sag_m": mt[3]})
}
fn overrides_json(o: &[Override]) -> Value {
    Value::Array(o.iter().map(|o| json!({"match": o.match_, "stiffness_scale": o.stiffness_scale, "drag": o.drag, "gravity": o.gravity})).collect())
}

pub fn run_sim(m: &Model, job: &Job) -> R<Value> {
    let tr = simulate(m, job, &job.overrides)?;
    let ctx = Ctx::new(m, job)?;
    let frames: Vec<Value> = tr.positions.iter().map(|ps| {
        Value::Array(ps.iter().map(|p| json!([r5(p[0]), r5(p[1]), r5(p[2])])).collect())
    }).collect();
    let motion = job.motion.iter().map(|e| format!("{}.{}", m.names[e.node], ["x", "y", "z"][e.axis])).collect::<Vec<_>>().join(", ");
    Ok(json!({
        "model": m.name, "match": job.match_, "dt": job.dt, "steps": job.steps, "every": job.record_every,
        "motion": motion,
        "joints": tr.joint_nodes.iter().map(|&i| json!(m.names[i])).collect::<Vec<_>>(),
        "frames": frames,
        "metrics": metrics_json(&ctx.metrics(&tr)),
    }))
}

pub fn run_batch(m: &Model, job: &Job, presets: &Value) -> R<Value> {
    let ctx = Ctx::new(m, job)?;
    let list = presets.as_array().ok_or("presets must be an array")?;
    let items: Vec<(String, Vec<Override>)> = list.iter().enumerate().map(|(i, p)| {
        let (name, ov) = if p.is_array() { (format!("preset{i}"), p) } else { (p["name"].as_str().map(String::from).unwrap_or(format!("preset{i}")), &p["overrides"]) };
        parse_overrides(ov).map(|o| (name, o))
    }).collect::<R<_>>()?;
    let out: Vec<R<Value>> = items.par_iter().map(|(name, ov)| {
        ctx.eval(ov).map(|mt| json!({"name": name, "overrides": overrides_json(ov), "metrics": metrics_json(&mt)}))
    }).collect();
    Ok(json!({"scores": out.into_iter().collect::<R<Vec<_>>>()?}))
}

// ---------- fit ----------
const DEFAULT_ABS_TOL: [f64; 4] = [1.0, 0.04, 0.002, 0.001];

fn halton(i: usize, base: usize) -> f64 {
    let (mut f, mut r, mut i) = (1.0, 0.0, i);
    while i > 0 { f /= base as f64; r += f * (i % base) as f64; i /= base; }
    r
}

pub fn run_fit(m: &Model, job: &Job, target: &Value) -> R<Value> {
    if job.overrides.is_empty() { return Err("fit needs at least one entry in job.overrides (initial guess + match)".into()); }
    let traj: Option<Vec<Vec<V3>>> = match target["frames"].as_array() {
        Some(fr) => Some(fr.iter().map(|f| f.as_array().ok_or("frames[f] must be an array").and_then(|js| js.iter().map(|p| f3(Some(p), [0.0; 3]).map_err(|_| "frames[f][j] must be [x,y,z]")).collect::<Result<Vec<V3>, _>>())).collect::<Result<_, _>>()?),
        None => None,
    };
    let tol_mm = target["tolerance_mm"].as_f64().unwrap_or(2.0);
    let tm = &target["metrics"];
    let mut tv = [0.0; 4];
    let mut active = [false; 4];
    for (i, n) in METRIC_NAMES.iter().enumerate() {
        if let Some(v) = tm[*n].as_f64() { tv[i] = v; active[i] = true; }
    }
    if traj.is_none() && !active.iter().any(|a| *a) { return Err("target needs either `frames` (trajectory) or target.metrics has none of max_lag_deg/settle_time_s/max_disp_m/sag_m".into()); }
    let rel = target["tolerance"]["relative"].as_f64().unwrap_or(0.05);
    let tol: Vec<f64> = METRIC_NAMES.iter().enumerate().map(|(i, n)| {
        let abs = target["tolerance"]["absolute"][*n].as_f64().unwrap_or(DEFAULT_ABS_TOL[i]);
        (rel * tv[i].abs()).max(abs)
    }).collect();
    let weights: Vec<f64> = METRIC_NAMES.iter().map(|n| target["weights"][*n].as_f64().unwrap_or(1.0)).collect();
    let max_evals = target["max_evals"].as_u64().unwrap_or(800) as usize;
    let b = |k: &str, d: [f64; 2]| -> [f64; 2] { target["bounds"][k].as_array().filter(|a| a.len() == 2).map(|a| [a[0].as_f64().unwrap_or(d[0]), a[1].as_f64().unwrap_or(d[1])]).unwrap_or(d) };
    let bounds_f = [b("stiffness_scale", [0.05, 3.0]), b("drag", [0.0, 1.0]), b("gravity", [0.0, 2.0])];
    let free: Vec<(usize, usize)> = match target["free"].as_array() {
        Some(a) => a.iter().map(|s| {
            let s = s.as_str().unwrap_or("");
            let (i, f) = s.split_once('.').ok_or(format!("free entry '{s}' must be '<override index>.<field>'"))?;
            let f = ["stiffness_scale", "drag", "gravity"].iter().position(|x| *x == f).ok_or(format!("unknown field in '{s}'"))?;
            Ok((i.parse::<usize>().map_err(|e| e.to_string())?, f))
        }).collect::<R<_>>()?,
        None => (0..job.overrides.len()).flat_map(|i| (0..3).map(move |f| (i, f))).collect(),
    };
    if free.is_empty() || free.iter().any(|(i, _)| *i >= job.overrides.len()) { return Err("invalid free parameter set".into()); }
    let dim = free.len();
    let lo: Vec<f64> = free.iter().map(|(_, f)| bounds_f[*f][0]).collect();
    let hi: Vec<f64> = free.iter().map(|(_, f)| bounds_f[*f][1]).collect();
    let ctx = Ctx::new(m, job)?;
    let build = |x: &[f64]| -> Vec<Override> {
        let mut o = job.overrides.clone();
        for (k, (i, f)) in free.iter().enumerate() {
            let v = x[k].clamp(lo[k], hi[k]);
            match f { 0 => o[*i].stiffness_scale = v, 1 => o[*i].drag = v, _ => o[*i].gravity = v }
        }
        o
    };
    // trajectory error: (mean squared error in mm^2, max error in mm); infinite on shape mismatch
    let traj_err = |tr: &Trace| -> (f64, f64) {
        let t = traj.as_ref().unwrap();
        if t.len() != tr.positions.len() || t.iter().zip(&tr.positions).any(|(a, b)| a.len() != b.len()) { return (f64::INFINITY, f64::INFINITY); }
        let (mut sq, mut n, mut mx) = (0.0, 0usize, 0.0f64);
        for (a, b) in t.iter().zip(&tr.positions) { for (p, q) in a.iter().zip(b) { let d = len(sub(*p, *q)) * 1000.0; sq += d * d; n += 1; mx = mx.max(d); } }
        (sq / n.max(1) as f64, mx)
    };
    let score = |x: &[f64]| -> (f64, [f64; 4]) {
        if traj.is_some() {
            return match simulate(m, job, &build(x)) {
                Ok(tr) => { let (e, _) = traj_err(&tr); (e, ctx.metrics(&tr)) }
                Err(_) => (f64::INFINITY, [f64::INFINITY; 4]),
            };
        }
        let mt = ctx.eval(&build(x)).unwrap_or([f64::INFINITY; 4]);
        let e: f64 = (0..4).filter(|i| active[*i]).map(|i| weights[i] * ((mt[i] - tv[i]) / tol[i]).powi(2)).sum();
        (if e.is_nan() { f64::INFINITY } else { e }, mt)
    };
    // stage 1: deterministic Halton sampling (+ the initial guess), parallel
    let primes = [2, 3, 5, 7, 11, 13, 17, 19, 23];
    let n_samples = (max_evals / 4).clamp(16, 200);
    let mut pts: Vec<Vec<f64>> = vec![(0..dim).map(|k| { let (i, f) = free[k]; [job.overrides[i].stiffness_scale, job.overrides[i].drag, job.overrides[i].gravity][f].clamp(lo[k], hi[k]) }).collect()];
    for s in 1..=n_samples { pts.push((0..dim).map(|k| lo[k] + (hi[k] - lo[k]) * halton(s, primes[k % primes.len()])).collect()); }
    let mut scored: Vec<(f64, Vec<f64>)> = pts.par_iter().map(|p| (score(p).0, p.clone())).collect();
    let mut evals = scored.len();
    scored.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    // stage 2: Nelder-Mead from the best few starts, parallel, equal budget
    let starts: Vec<Vec<f64>> = scored.iter().take(3).map(|s| s.1.clone()).collect();
    let per = (max_evals.saturating_sub(evals) / starts.len()).max(10);
    let results: Vec<(f64, Vec<f64>, usize)> = starts.par_iter().map(|s| nelder_mead(&score, s, &lo, &hi, per)).collect();
    let mut best = (scored[0].0, scored[0].1.clone());
    for (e, x, n) in results {
        evals += n;
        if e < best.0 { best = (e, x); }
    }
    let ov = build(&best.1);
    let (err, mt) = score(&best.1);
    evals += 1;
    if traj.is_some() {
        let tr = simulate(m, job, &ov)?;
        let (mse, mx) = traj_err(&tr);
        if !mx.is_finite() { return Err("target frames/joints do not match the simulated recording (check every/steps/match/include_end)".into()); }
        return Ok(json!({
            "overrides": overrides_json(&ov), "metrics": metrics_json(&mt),
            "rms_mm": mse.sqrt(), "max_mm": mx, "tolerance_mm": tol_mm, "within_tolerance": mx <= tol_mm,
            "final_error": err, "evals": evals,
        }));
    }
    let per_metric: Vec<Value> = (0..4).filter(|i| active[*i]).map(|i| json!({
        "metric": METRIC_NAMES[i], "target": tv[i], "value": mt[i], "abs_error": (mt[i] - tv[i]).abs(), "tolerance": tol[i], "ok": (mt[i] - tv[i]).abs() <= tol[i],
    })).collect();
    let ok = per_metric.iter().all(|p| p["ok"].as_bool().unwrap_or(false));
    Ok(json!({
        "overrides": overrides_json(&ov), "metrics": metrics_json(&mt), "target": tm,
        "within_tolerance": ok, "per_metric": per_metric, "final_error": err, "evals": evals,
    }))
}

fn nelder_mead(f: &(dyn Fn(&[f64]) -> (f64, [f64; 4]) + Sync), x0: &[f64], lo: &[f64], hi: &[f64], budget: usize) -> (f64, Vec<f64>, usize) {
    let n = x0.len();
    let clamp = |x: &mut Vec<f64>| { for k in 0..n { x[k] = x[k].clamp(lo[k], hi[k]); } };
    let mut evals = 0;
    let eval = |x: &Vec<f64>, evals: &mut usize| { *evals += 1; f(x).0 };
    let mut sx: Vec<(f64, Vec<f64>)> = vec![];
    let mut p0 = x0.to_vec();
    clamp(&mut p0);
    sx.push((eval(&p0, &mut evals), p0.clone()));
    for k in 0..n {
        let mut p = p0.clone();
        let step = 0.1 * (hi[k] - lo[k]);
        p[k] = if p[k] + step <= hi[k] { p[k] + step } else { p[k] - step };
        sx.push((eval(&p, &mut evals), p));
    }
    while evals + 2 <= budget {
        sx.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        if sx[n].0 - sx[0].0 < 1e-12 { break; }
        let cen: Vec<f64> = (0..n).map(|k| sx[..n].iter().map(|s| s.1[k]).sum::<f64>() / n as f64).collect();
        let along = |t: f64| -> Vec<f64> { let mut p: Vec<f64> = (0..n).map(|k| cen[k] + t * (sx[n].1[k] - cen[k])).collect(); clamp(&mut p); p };
        let xr = along(-1.0);
        let fr = eval(&xr, &mut evals);
        if fr < sx[0].0 {
            let xe = along(-2.0);
            let fe = eval(&xe, &mut evals);
            sx[n] = if fe < fr { (fe, xe) } else { (fr, xr) };
        } else if fr < sx[n - 1].0 {
            sx[n] = (fr, xr);
        } else {
            let xc = if fr < sx[n].0 { along(-0.5) } else { along(0.5) };
            let fc = eval(&xc, &mut evals);
            if fc < sx[n].0.min(fr) {
                sx[n] = (fc, xc);
            } else {
                let b = sx[0].1.clone();
                for i in 1..=n {
                    let mut p: Vec<f64> = (0..n).map(|k| b[k] + 0.5 * (sx[i].1[k] - b[k])).collect();
                    clamp(&mut p);
                    sx[i] = (eval(&p, &mut evals), p);
                }
            }
        }
    }
    sx.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    (sx[0].0, sx[0].1.clone(), evals)
}


// ---------- diagnostics ----------
const AXIS: [&str; 3] = ["x", "y", "z"];
/// Compare against a reference trace under several convention variants; per-joint / per-frame error report.
pub fn run_diff(m: &Model, job: &Job, rf: &Value) -> R<Value> {
    let rframes = rf["frames"].as_array().ok_or("reference has no frames")?;
    let mut out = vec![];
    for (pf, wf) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut j = job.clone();
        j.motion_parent_frame = pf;
        j.full_world_first = wf;
        let tr = simulate(m, &j, &job.overrides)?;
        let names: Vec<&str> = tr.joint_nodes.iter().map(|&i| m.names[i].as_str()).collect();
        let ref_names: Vec<&str> = rf["joints"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
        let mut v = json!({"motion_frame": if pf { "parent" } else { "local" }, "world_update": if wf { "full" } else { "ancestors" }, "frames": [tr.positions.len(), rframes.len()]});
        if tr.positions.len() != rframes.len() || (!ref_names.is_empty() && ref_names != names) {
            v["error"] = json!("frame count or joint names differ");
            out.push(v);
            continue;
        }
        let mut per_joint = vec![0.0f64; names.len()];
        let mut per_frame = vec![0.0f64; rframes.len()];
        for (f, (a, b)) in tr.positions.iter().zip(rframes).enumerate() {
            for (jn, (p, q)) in a.iter().zip(b.as_array().unwrap()).enumerate() {
                let q = f3(Some(q), [0.0; 3])?;
                let d = len(sub(*p, q)) * 1000.0;
                per_joint[jn] = per_joint[jn].max(d);
                per_frame[f] = per_frame[f].max(d);
            }
        }
        let worst = per_joint.iter().cloned().fold(0.0, f64::max);
        let wj = per_joint.iter().position(|x| *x == worst).unwrap_or(0);
        v["max_mm"] = json!(worst);
        v["worst_joint"] = json!(names[wj]);
        v["per_frame_max_mm"] = json!(per_frame.iter().map(|x| (x * 1000.0).round() / 1000.0).collect::<Vec<_>>());
        v["per_joint_max_mm"] = json!(names.iter().zip(&per_joint).map(|(n, d)| json!({"joint": n, "mm": (d * 1000.0).round() / 1000.0})).collect::<Vec<_>>());
        out.push(v);
    }
    Ok(json!({"variants": out}))
}

/// Structure facts that affect the simulation (center, rest rotations of the motion bones, scales, colliders).
pub fn run_inspect(m: &Model, job: &Job) -> R<Value> {
    let sim = Sim::new(m, &[])?;
    let q = |q: Quat| json!([q[0], q[1], q[2], q[3]]);
    let non_unit: Vec<Value> = (0..m.names.len()).filter(|&i| m.s[i].iter().any(|v| (v - 1.0).abs() > 1e-9)).map(|i| json!({"node": i, "name": m.names[i], "scale": m.s[i]})).collect();
    let motion: Vec<Value> = job.motion.iter().map(|e| json!({"node": e.node, "name": m.names[e.node], "axis": AXIS[e.axis], "rest_local_q": q(m.q[e.node]), "parent_world_q": q(sim.parent_rot[e.node]), "world_pos": pos(&sim.world[e.node])})).collect();
    let mut centers: Vec<usize> = m.springs.iter().map(|s| s.center).collect();
    centers.sort(); centers.dedup();
    let centers: Vec<Value> = centers.iter().map(|&c| json!({"node": c, "name": m.names[c], "parent": m.parent[c], "world": sim.world[c], "descendant_of_motion_bone": job.motion.iter().any(|e| { let mut h = Some(c); while let Some(x) = h { if x == e.node { return true; } h = m.parent[x]; } false })})).collect();
    let settings = |f: &dyn Fn(&Settings) -> f64| { let v: Vec<f64> = m.springs.iter().flat_map(|s| s.joints.iter().map(|j| f(&j.1))).collect(); json!([v.iter().cloned().fold(f64::INFINITY, f64::min), v.iter().cloned().fold(f64::NEG_INFINITY, f64::max)]) };
    Ok(json!({
        "nodes": m.names.len(), "springs": m.springs.len(), "colliders": m.colliders.len(), "collider_groups": m.groups.len(),
        "springs_with_colliders": m.springs.iter().filter(|s| !s.groups.is_empty()).count(),
        "centers": centers, "motion": motion, "non_unit_scale_nodes": non_unit,
        "joint_count": sim.joints.len(),
        "ranges": {"stiffness": settings(&|s| s.stiffness), "drag": settings(&|s| s.drag), "gravity_power": settings(&|s| s.gravity_power), "hit_radius": settings(&|s| s.hit_radius)},
        "colliders_on_spring_bone_nodes": m.colliders.iter().filter(|c| sim.is_bone[c.node]).count(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Reference values come from running the real @pixiv/three-vrm-springbone 3.3.1
    // (VRMSpringBoneColliderShape*.calculateCollision, hitRadius 0.03) on the same colliders/matrix.
    #[test]
    fn shape_collision_matches_three_vrm() {
        let mut m4 = [0.0; 16];
        m4.copy_from_slice(&[0.7495962650805186,-0.06288291126829954,0.6589014940397084,0.0,-0.15195068551164023,0.9525413079173762,0.2637727163366157,0.0,-0.644217687237691,-0.2978435767000479,0.7044663052755917,0.0,0.1,0.2,-0.3,1.0]);
        let w = from_gltf_matrix(&m4);
        let mk = |k: &str| match k {
            "capsOut" => Collider { node: 0, offset: [0.0, 0.05, 0.1], radius: 0.08, tail: Some([0.05, -0.3, 0.2]), inside: false },
            "capsIn" => Collider { node: 0, offset: [0.0, 0.05, 0.1], radius: 0.35, tail: Some([0.05, -0.3, 0.2]), inside: true },
            _ => Collider { node: 0, offset: [0.01, 0.02, 0.03], radius: 0.2, tail: None, inside: true },
        };
        let cases: &[(&str, V3, f64, Option<V3>)] = &[
        ("capsOut", [0.15,0.3,-0.2], 0.038007889944706344, None),
        ("capsOut", [0.12,0.25,-0.28], 0.006409152104171104, None),
        ("capsOut", [0.1,0.2,-0.3], -7.578368105901068e-05, Some([0.6419102542042957,0.022818357880684596,-0.7664401790687942])),
        ("capsOut", [0.3,0.5,0.0], 0.33768396973488796, None),
        ("capsOut", [0.0,0.0,0.0], 0.10423683407494976, None),
        ("capsIn", [0.15,0.3,-0.2], 0.1719921100552936, None),
        ("capsIn", [0.12,0.25,-0.28], 0.20359084789582885, None),
        ("capsIn", [0.1,0.2,-0.3], 0.21007578368105895, None),
        ("capsIn", [0.3,0.5,0.0], -0.127683969734888, Some([-0.6076145705204433,-0.6302599855009897,-0.4832979250602566])),
        ("capsIn", [0.0,0.0,0.0], 0.1057631659250502, None),
        ("sphIn", [0.15,0.3,-0.2], 0.040038742181972675, None),
        ("sphIn", [0.12,0.25,-0.28], 0.11498931053349598, None),
        ("sphIn", [0.1,0.2,-0.3], 0.1325834261322606, None),
        ("sphIn", [0.3,0.5,0.0], -0.2792847023531818, Some([-0.47824815879809274,-0.6466129577386878,-0.5942813992467374])),
        ("sphIn", [0.0,0.0,0.0], -0.17988810283762904, Some([0.24330755356648334,0.5987248152929584,-0.7631055169043829])),
        ];
        let mut pushed = 0;
        for (k, p, d, dir) in cases {
            let (dist, dv) = shape_collision(&mk(k), &w, *p, 0.03);
            assert!((dist - d).abs() < 1e-9, "{k} {p:?}: {dist} vs {d}");
            if let Some(r) = dir {
                pushed += 1;
                for a in 0..3 { assert!((dv[a] - r[a]).abs() < 1e-9, "{k} {p:?} dir {dv:?} vs {r:?}"); }
            }
        }
        assert!(pushed >= 4);
    }
}
