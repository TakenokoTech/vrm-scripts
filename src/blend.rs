use crate::glb::{Glb, PrimRef};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub struct Delta {
    pub vertex: usize,
    pub joint: String,
    pub add: f64,
}

pub fn parse_deltas(v: &Value) -> Result<Vec<Delta>, String> {
    v.as_array()
        .ok_or("deltas.json must be an array")?
        .iter()
        .map(|d| {
            Ok(Delta {
                vertex: d["vertex"].as_u64().ok_or("delta.vertex")? as usize,
                joint: d["joint"].as_str().ok_or("delta.joint")?.to_string(),
                add: d["add"].as_f64().ok_or("delta.add")?,
            })
        })
        .collect()
}

/// Per-vertex weight update on a (joint index, weight) list.
fn apply(w: &mut Vec<(u32, f64)>, joint: u32, add: f64) {
    let old = w.iter().find(|e| e.0 == joint).map(|e| e.1).unwrap_or(0.0);
    let new = (old + add).clamp(0.0, 0.9);
    let k = if 1.0 - old > 1e-12 { (1.0 - new) / (1.0 - old) } else { 0.0 };
    for e in w.iter_mut() {
        if e.0 != joint {
            e.1 *= k;
        }
    }
    match w.iter_mut().find(|e| e.0 == joint) {
        Some(e) => e.1 = new,
        None => w.push((joint, new)),
    }
}

fn finalize(mut w: Vec<(u32, f64)>) -> ([u32; 4], [f64; 4]) {
    w.retain(|e| e.1 > 0.0);
    w.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    w.truncate(4);
    let s: f64 = w.iter().map(|e| e.1).sum();
    let (mut j, mut o) = ([0u32; 4], [0.0f64; 4]);
    for (i, e) in w.iter().enumerate() {
        j[i] = e.0;
        o[i] = e.1 / s;
    }
    (j, o)
}

fn append_view(g: &mut Glb, data: &[u8], ctype: u32, count: usize) -> usize {
    while g.bin.len() % 4 != 0 {
        g.bin.push(0);
    }
    let off = g.bin.len();
    g.bin.extend_from_slice(data);
    let len = g.bin.len();
    g.json["buffers"][0]["byteLength"] = json!(len);
    let views = g.json["bufferViews"].as_array_mut().expect("bufferViews");
    views.push(json!({"buffer": 0, "byteOffset": off, "byteLength": data.len(), "target": 34962}));
    let bv = views.len() - 1;
    let accs = g.json["accessors"].as_array_mut().expect("accessors");
    accs.push(json!({"bufferView": bv, "componentType": ctype, "count": count, "type": "VEC4"}));
    accs.len() - 1
}

pub fn run(input: &[u8], garment: &str, deltas: &[Delta]) -> Result<Vec<u8>, String> {
    let mut g = Glb::parse(input)?;
    let orig_bin = g.bin.clone();
    let r: PrimRef = g.find_prim(garment).ok_or(format!("no primitive with material containing '{garment}'"))?;
    let skin = r.skin.ok_or("garment node has no skin")?;
    let ja = g.attr(&r, "JOINTS_0").ok_or("no JOINTS_0")?;
    let wa = g.attr(&r, "WEIGHTS_0").ok_or("no WEIGHTS_0")?;
    let pa = g.attr(&r, "POSITION").ok_or("no POSITION")?;
    let n = g.accessor_info(pa)?.count;
    let (jf, ji) = g.read_f64(ja)?;
    let (wf, _) = g.read_f64(wa)?;
    if jf.len() != n * 4 || wf.len() != n * 4 {
        return Err("JOINTS_0/WEIGHTS_0 count differs from POSITION".into());
    }

    let scene = g.scene();
    let skin_joints: Vec<usize> = g.json["skins"][skin]["joints"].as_array().ok_or("skin.joints")?.iter().map(|v| v.as_u64().unwrap_or(0) as usize).collect();
    let mut by_vertex: BTreeMap<usize, Vec<(u32, f64)>> = BTreeMap::new();
    for d in deltas {
        if d.vertex >= n {
            return Err(format!("vertex {} out of range (count {n})", d.vertex));
        }
        let node = scene.names.iter().enumerate().filter(|(_, nm)| **nm == d.joint).map(|(i, _)| i).find(|i| skin_joints.contains(i)).ok_or(format!("joint '{}' not in garment skin", d.joint))?;
        let j = skin_joints.iter().position(|&x| x == node).unwrap() as u32;
        let w = by_vertex.entry(d.vertex).or_insert_with(|| {
            let mut w: Vec<(u32, f64)> = vec![];
            for k in 0..4 {
                let (jj, ww) = (jf[d.vertex * 4 + k] as u32, wf[d.vertex * 4 + k]);
                if ww > 0.0 {
                    match w.iter_mut().find(|e| e.0 == jj) {
                        Some(e) => e.1 += ww,
                        None => w.push((jj, ww)),
                    }
                }
            }
            w
        });
        apply(w, j, d.add);
    }

    let (mut jn, mut wn): (Vec<[u32; 4]>, Vec<[f64; 4]>) = (0..n).map(|i| ([jf[i * 4] as u32, jf[i * 4 + 1] as u32, jf[i * 4 + 2] as u32, jf[i * 4 + 3] as u32], [wf[i * 4], wf[i * 4 + 1], wf[i * 4 + 2], wf[i * 4 + 3]])).unzip();
    for (v, w) in by_vertex {
        let (j, ww) = finalize(w);
        jn[v] = j;
        wn[v] = ww;
    }

    let wide = ji.ctype != 5121 || jn.iter().flatten().any(|&j| j > 255);
    let mut jb = Vec::new();
    for j in jn.iter().flatten() {
        if wide { jb.extend_from_slice(&(*j as u16).to_le_bytes()) } else { jb.push(*j as u8) }
    }
    let mut wb = Vec::new();
    for w in wn.iter().flatten() {
        wb.extend_from_slice(&(*w as f32).to_le_bytes());
    }
    let nj = append_view(&mut g, &jb, if wide { 5123 } else { 5121 }, n);
    let nw = append_view(&mut g, &wb, 5126, n);
    let attrs = &mut g.json["meshes"][r.mesh]["primitives"][r.prim]["attributes"];
    attrs["JOINTS_0"] = json!(nj);
    attrs["WEIGHTS_0"] = json!(nw);
    let out = g.to_bytes();

    // Re-parse and verify
    let g2 = Glb::parse(&out)?;
    if !g2.bin.starts_with(&orig_bin) {
        return Err("verification failed: original BIN content changed".into());
    }
    let r2 = g2.find_prim(garment).ok_or("verification: prim lost")?;
    let cnt = |name: &str| -> Result<usize, String> { Ok(g2.accessor_info(g2.attr(&r2, name).ok_or(format!("verification: {name} missing"))?)?.count) };
    let (cp, cj, cw) = (cnt("POSITION")?, cnt("JOINTS_0")?, cnt("WEIGHTS_0")?);
    if cj != cp || cw != cp {
        return Err(format!("verification failed: POSITION {cp}, JOINTS_0 {cj}, WEIGHTS_0 {cw}"));
    }
    Ok(out)
}
