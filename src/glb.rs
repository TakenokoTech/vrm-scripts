use crate::math::*;
use serde_json::Value;

pub struct Glb {
    pub json: Value,
    pub bin: Vec<u8>,
}

type R<T> = Result<T, String>;

fn u32le(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

impl Glb {
    pub fn parse(d: &[u8]) -> R<Glb> {
        if d.len() < 12 || &d[0..4] != b"glTF" {
            return Err("not a GLB file".into());
        }
        if u32le(d, 4) != 2 {
            return Err("unsupported GLB version".into());
        }
        let total = (u32le(d, 8) as usize).min(d.len());
        let (mut off, mut json, mut bin) = (12, None, None);
        while off + 8 <= total {
            let len = u32le(d, off) as usize;
            let ty = u32le(d, off + 4);
            let (s, e) = (off + 8, off + 8 + len);
            if e > d.len() {
                return Err("truncated GLB chunk".into());
            }
            match ty {
                0x4E4F534A if json.is_none() => {
                    json = Some(serde_json::from_slice(&d[s..e]).map_err(|e| format!("JSON: {e}"))?)
                }
                0x004E4942 if bin.is_none() => bin = Some(d[s..e].to_vec()),
                _ => {}
            }
            off = e + (4 - e % 4) % 4;
        }
        Ok(Glb { json: json.ok_or("no JSON chunk")?, bin: bin.ok_or("no BIN chunk")? })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut j = serde_json::to_vec(&self.json).unwrap();
        while j.len() % 4 != 0 {
            j.push(b' ');
        }
        let mut b = self.bin.clone();
        while b.len() % 4 != 0 {
            b.push(0);
        }
        let total = 12 + 8 + j.len() + 8 + b.len();
        let mut o = Vec::with_capacity(total);
        o.extend_from_slice(b"glTF");
        o.extend_from_slice(&2u32.to_le_bytes());
        o.extend_from_slice(&(total as u32).to_le_bytes());
        o.extend_from_slice(&(j.len() as u32).to_le_bytes());
        o.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
        o.extend_from_slice(&j);
        o.extend_from_slice(&(b.len() as u32).to_le_bytes());
        o.extend_from_slice(&0x004E4942u32.to_le_bytes());
        o.extend_from_slice(&b);
        o
    }

    fn arr(&self, key: &str) -> &[Value] {
        self.json.get(key).and_then(|v| v.as_array()).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// Accessor layout; `offset == None` (no bufferView) means all zeros.
    pub fn accessor_info(&self, idx: usize) -> R<AccInfo> {
        let a = self.arr("accessors").get(idx).ok_or(format!("accessor {idx} missing"))?;
        if a.get("sparse").is_some() {
            return Err("sparse accessor unsupported".into());
        }
        let count = a["count"].as_u64().ok_or("accessor.count")? as usize;
        let ctype = a["componentType"].as_u64().ok_or("accessor.componentType")? as u32;
        let ncomp = match a["type"].as_str().unwrap_or("") {
            "SCALAR" => 1,
            "VEC2" => 2,
            "VEC3" => 3,
            "VEC4" => 4,
            "MAT4" => 16,
            t => return Err(format!("unsupported accessor type {t}")),
        };
        let csize = comp_size(ctype)?;
        let normalized = a["normalized"].as_bool().unwrap_or(false);
        let mut offset = None;
        let mut stride = csize * ncomp;
        if let Some(bv) = a.get("bufferView").and_then(|v| v.as_u64()) {
            let v = self.arr("bufferViews").get(bv as usize).ok_or("bufferView missing")?;
            if v["buffer"].as_u64().unwrap_or(0) != 0 {
                return Err("only buffer 0 (GLB BIN) is supported".into());
            }
            let o = v["byteOffset"].as_u64().unwrap_or(0) as usize + a["byteOffset"].as_u64().unwrap_or(0) as usize;
            if let Some(s) = v["byteStride"].as_u64() {
                stride = s as usize;
            }
            let end = if count == 0 { o } else { o + stride * (count - 1) + csize * ncomp };
            if end > self.bin.len() {
                return Err(format!("accessor {idx} exceeds BIN"));
            }
            offset = Some(o);
        }
        Ok(AccInfo { count, ctype, ncomp, normalized, offset, stride })
    }

    pub fn read_f64(&self, idx: usize) -> R<(Vec<f64>, AccInfo)> {
        let i = self.accessor_info(idx)?;
        let cs = comp_size(i.ctype)?;
        let mut out = vec![0.0; i.count * i.ncomp];
        if let Some(o) = i.offset {
            for e in 0..i.count {
                for c in 0..i.ncomp {
                    let p = o + e * i.stride + c * cs;
                    out[e * i.ncomp + c] = read_comp(&self.bin[p..p + cs], i.ctype, i.normalized);
                }
            }
        }
        Ok((out, i))
    }

    /// All primitives in file order (nodes by index, then their mesh's primitives).
    pub fn all_prims(&self) -> Vec<PrimRef> {
        let mut out = vec![];
        for (n, node) in self.arr("nodes").iter().enumerate() {
            let Some(m) = node.get("mesh").and_then(|v| v.as_u64()) else { continue };
            let Some(prims) = self.arr("meshes").get(m as usize).and_then(|x| x.get("primitives")).and_then(|v| v.as_array()) else { continue };
            for (p, prim) in prims.iter().enumerate() {
                let material_idx = prim.get("material").and_then(|v| v.as_u64()).map(|v| v as usize);
                let name = material_idx.and_then(|mi| self.arr("materials").get(mi)).and_then(|m| m.get("name")).and_then(|v| v.as_str()).unwrap_or("");
                out.push(PrimRef {
                    node: n,
                    mesh: m as usize,
                    prim: p,
                    skin: node.get("skin").and_then(|v| v.as_u64()).map(|v| v as usize),
                    material: name.to_string(),
                    material_idx,
                });
            }
        }
        out
    }

    pub fn find_prim(&self, sub: &str) -> Option<PrimRef> {
        self.all_prims().into_iter().find(|r| r.material.contains(sub))
    }

    pub fn prim_json(&self, r: &PrimRef) -> &Value {
        &self.json["meshes"][r.mesh]["primitives"][r.prim]
    }

    pub fn attr(&self, r: &PrimRef, name: &str) -> Option<usize> {
        self.prim_json(r)["attributes"][name].as_u64().map(|v| v as usize)
    }

    pub fn scene(&self) -> Scene {
        let nodes = self.arr("nodes");
        let n = nodes.len();
        let (mut names, mut local, mut parent) = (vec![], vec![], vec![None; n]);
        for node in nodes {
            names.push(node["name"].as_str().unwrap_or("").to_string());
            let f = |k: &str, d: &[f64]| -> Vec<f64> {
                node.get(k).and_then(|v| v.as_array()).map(|a| a.iter().map(|x| x.as_f64().unwrap_or(0.0)).collect()).unwrap_or(d.to_vec())
            };
            let trs = if node.get("matrix").is_some() {
                let m = f("matrix", &[1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.]);
                let mut a = [0.0; 16];
                a.copy_from_slice(&m[..16]);
                let (t, q, s) = decompose(&from_gltf_matrix(&a));
                Trs { t, q, s }
            } else {
                let (t, q, s) = (f("translation", &[0.; 3]), f("rotation", &[0., 0., 0., 1.]), f("scale", &[1.; 3]));
                Trs { t: [t[0], t[1], t[2]], q: [q[0], q[1], q[2], q[3]], s: [s[0], s[1], s[2]] }
            };
            local.push(trs);
        }
        for (i, node) in nodes.iter().enumerate() {
            for c in node.get("children").and_then(|v| v.as_array()).into_iter().flatten() {
                if let Some(c) = c.as_u64().map(|v| v as usize).filter(|&c| c < n) {
                    parent[c] = Some(i);
                }
            }
        }
        let mut order: Vec<usize> = (0..n).filter(|&i| parent[i].is_none()).collect();
        let mut k = 0;
        while k < order.len() {
            let i = order[k];
            k += 1;
            for c in nodes[i].get("children").and_then(|v| v.as_array()).into_iter().flatten() {
                if let Some(c) = c.as_u64() {
                    if (c as usize) < n {
                        order.push(c as usize);
                    }
                }
            }
        }
        Scene { names, local, parent, order }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AccInfo {
    pub count: usize,
    pub ctype: u32,
    pub ncomp: usize,
    pub normalized: bool,
    pub offset: Option<usize>,
    pub stride: usize,
}

#[derive(Clone, Debug)]
pub struct PrimRef {
    pub node: usize,
    pub mesh: usize,
    pub prim: usize,
    pub skin: Option<usize>,
    pub material: String,
    pub material_idx: Option<usize>,
}

fn comp_size(t: u32) -> R<usize> {
    Ok(match t {
        5120 | 5121 => 1,
        5122 | 5123 => 2,
        5125 | 5126 => 4,
        _ => return Err(format!("bad componentType {t}")),
    })
}

fn read_comp(b: &[u8], t: u32, norm: bool) -> f64 {
    match t {
        5120 => {
            let v = b[0] as i8 as f64;
            if norm { (v / 127.0).max(-1.0) } else { v }
        }
        5121 => b[0] as f64 / if norm { 255.0 } else { 1.0 },
        5122 => {
            let v = i16::from_le_bytes([b[0], b[1]]) as f64;
            if norm { (v / 32767.0).max(-1.0) } else { v }
        }
        5123 => u16::from_le_bytes([b[0], b[1]]) as f64 / if norm { 65535.0 } else { 1.0 },
        5125 => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
        _ => f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
    }
}

#[derive(Clone, Copy)]
pub struct Trs {
    pub t: V3,
    pub q: Quat,
    pub s: V3,
}

pub struct Scene {
    pub names: Vec<String>,
    pub local: Vec<Trs>,
    pub parent: Vec<Option<usize>>,
    order: Vec<usize>,
}

impl Scene {
    pub fn node_by_name(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n == name)
    }

    /// pose: (node, q_pose). The node rotation is replaced by q_pose ⊗ q_rest.
    pub fn world(&self, pose: &[(usize, Quat)]) -> Vec<Mat4> {
        self.world_ex(pose, &[])
    }

    /// Like `world`, with `post` = (node, matrix) multiplied on the right of that node's local matrix
    /// (after TRS composition, before the parent's).
    pub fn world_ex(&self, pose: &[(usize, Quat)], post: &[(usize, Mat4)]) -> Vec<Mat4> {
        let mut w = vec![ident(); self.local.len()];
        for &i in &self.order {
            let mut l = self.local[i];
            if let Some((_, qp)) = pose.iter().find(|(n, _)| *n == i) {
                l.q = qmul(*qp, l.q);
            }
            let mut m = from_trs(l.t, l.q, l.s);
            if let Some((_, p)) = post.iter().find(|(n, _)| *n == i) {
                m = mul(&m, p);
            }
            w[i] = match self.parent[i] {
                Some(p) => mul(&w[p], &m),
                None => m,
            };
        }
        w
    }
}

pub struct SkinnedPrim {
    pub pos: Vec<V3>,
    pub tris: Vec<[usize; 3]>,
    pub node: usize,
    joints: Vec<[u32; 4]>,
    weights: Vec<[f64; 4]>,
    skin_nodes: Vec<usize>,
    ibm: Vec<Mat4>,
}

impl SkinnedPrim {
    pub fn load(g: &Glb, r: &PrimRef) -> R<SkinnedPrim> {
        let pa = g.attr(r, "POSITION").ok_or("prim has no POSITION")?;
        let (p, pi) = g.read_f64(pa)?;
        if pi.ncomp != 3 {
            return Err("POSITION must be VEC3".into());
        }
        let pos: Vec<V3> = p.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
        let pj = g.prim_json(r);
        if let Some(m) = pj.get("mode").and_then(|v| v.as_u64()) {
            if m != 4 {
                return Err("only triangle-list primitives are supported".into());
            }
        }
        let tris: Vec<[usize; 3]> = match pj.get("indices").and_then(|v| v.as_u64()) {
            Some(ia) => g.read_f64(ia as usize)?.0.chunks_exact(3).map(|c| [c[0] as usize, c[1] as usize, c[2] as usize]).collect(),
            None => (0..pos.len() / 3).map(|i| [3 * i, 3 * i + 1, 3 * i + 2]).collect(),
        };
        if tris.iter().any(|t| t.iter().any(|&i| i >= pos.len())) {
            return Err("index out of range".into());
        }
        let (mut joints, mut weights, mut skin_nodes, mut ibm) = (vec![], vec![], vec![], vec![]);
        if let (Some(ja), Some(wa), Some(s)) = (g.attr(r, "JOINTS_0"), g.attr(r, "WEIGHTS_0"), r.skin) {
            let (j, _) = g.read_f64(ja)?;
            let (w, _) = g.read_f64(wa)?;
            joints = j.chunks(4).map(|c| [c[0] as u32, c[1] as u32, c[2] as u32, c[3] as u32]).collect();
            weights = w.chunks(4).map(|c| [c[0], c[1], c[2], c[3]]).collect();
            if joints.len() != pos.len() || weights.len() != pos.len() {
                return Err("JOINTS_0/WEIGHTS_0 count differs from POSITION".into());
            }
            let sk = g.json["skins"].get(s).ok_or("skin missing")?;
            skin_nodes = sk["joints"].as_array().ok_or("skin.joints")?.iter().map(|v| v.as_u64().unwrap_or(0) as usize).collect();
            ibm = match sk.get("inverseBindMatrices").and_then(|v| v.as_u64()) {
                Some(ia) => g.read_f64(ia as usize)?.0.chunks(16).map(|c| {
                    let mut a = [0.0; 16];
                    a.copy_from_slice(c);
                    from_gltf_matrix(&a)
                }).collect(),
                None => vec![ident(); skin_nodes.len()],
            };
            if ibm.len() < skin_nodes.len() {
                return Err("inverseBindMatrices too short".into());
            }
            if joints.iter().zip(&weights).any(|(j, w)| (0..4).any(|k| w[k] != 0.0 && j[k] as usize >= skin_nodes.len())) {
                return Err("joint index out of range".into());
            }
        }
        Ok(SkinnedPrim { pos, tris, node: r.node, joints, weights, skin_nodes, ibm })
    }

    /// Skinned positions; prims without a skin/JOINTS_0 are returned untransformed.
    pub fn skin_or_raw(&self, world: &[Mat4]) -> Vec<V3> {
        if self.skin_nodes.is_empty() { self.pos.clone() } else { self.skin(world) }
    }

    /// three.js SkinnedMesh.getVertexPosition * matrixWorld: `bind` is the mesh world matrix at bind time
    /// (attached bind mode), `mesh_world` its current world matrix, `bind_inv` the inverse of `bind`.
    pub fn skin_three(&self, world: &[Mat4], bind: &Mat4, bind_inv: &Mat4, mesh_world: &Mat4) -> Vec<V3> {
        let out_m = mul(mesh_world, bind_inv);
        let jm: Vec<Mat4> = self.skin_nodes.iter().zip(&self.ibm).map(|(&n, b)| mul(&world[n], b)).collect();
        self.pos
            .iter()
            .zip(self.joints.iter().zip(&self.weights))
            .map(|(&p, (j, w))| {
                let base = xform(bind, p);
                let mut o = [0.0; 3];
                for k in 0..4 {
                    if w[k] != 0.0 {
                        let q = xform(&jm[j[k] as usize], base);
                        for a in 0..3 {
                            o[a] += w[k] * q[a];
                        }
                    }
                }
                xform(&out_m, o)
            })
            .collect()
    }

    pub fn is_skinned(&self) -> bool { !self.skin_nodes.is_empty() }

    pub fn skin(&self, world: &[Mat4]) -> Vec<V3> {
        if self.skin_nodes.is_empty() {
            return self.pos.iter().map(|&p| xform(&world[self.node], p)).collect();
        }
        let jm: Vec<Mat4> = self.skin_nodes.iter().zip(&self.ibm).map(|(&n, b)| mul(&world[n], b)).collect();
        self.pos
            .iter()
            .zip(self.joints.iter().zip(&self.weights))
            .map(|(&p, (j, w))| {
                let mut o = [0.0; 3];
                for k in 0..4 {
                    if w[k] != 0.0 {
                        let q = xform(&jm[j[k] as usize], p);
                        for a in 0..3 {
                            o[a] += w[k] * q[a];
                        }
                    }
                }
                o
            })
            .collect()
    }
}
