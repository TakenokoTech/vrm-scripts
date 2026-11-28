use serde_json::{json, Value};
use vrm_pen::{blend, check, glb::Glb};

const NAMES: [&str; 5] = ["J_Bip_C_Hips", "J_Bip_C_Spine", "J_Bip_C_Chest", "J_Bip_L_UpperLeg", "J_Bip_L_LowerLeg"];

fn f32s(v: &[f32]) -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() }

/// body: skin prim (all vertices on Hips). garment: per-vertex (position, joint index) with weight 1.0.
fn build(body_pos: &[[f32; 3]], body_idx: &[u16], garment: &[([f32; 3], u8)], ibm_shift: f32) -> Vec<u8> {
    let mut bin = vec![];
    let mut views = vec![];
    let mut accs = vec![];
    let mut add = |bin: &mut Vec<u8>, data: Vec<u8>, ct: u32, count: usize, ty: &str| {
        while bin.len() % 4 != 0 { bin.push(0); }
        views.push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":data.len()}));
        bin.extend(data);
        accs.push(json!({"bufferView":views.len()-1,"componentType":ct,"count":count,"type":ty}));
        accs.len() - 1
    };
    // joint world positions at rest: hips (0,1,0), upper leg (0.1,1,0), others at hips
    let wpos = [[0., 1., 0.], [0., 1., 0.], [0., 1., 0.], [0.1, 1., 0.], [0.1, 1., 0.]];
    let ibm: Vec<f32> = wpos.iter().flat_map(|p| {
        let mut m = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., -p[0], -p[1] + ibm_shift, -p[2], 1.];
        m[13] = -p[1] + ibm_shift;
        m
    }).collect();
    let a_ibm = add(&mut bin, f32s(&ibm), 5126, 5, "MAT4");
    let a_bp = add(&mut bin, f32s(&body_pos.concat()), 5126, body_pos.len(), "VEC3");
    let a_bi = add(&mut bin, body_idx.iter().flat_map(|i| i.to_le_bytes()).collect(), 5123, body_idx.len(), "SCALAR");
    let a_bj = add(&mut bin, body_pos.iter().flat_map(|_| [0u8, 0, 0, 0]).collect(), 5121, body_pos.len(), "VEC4");
    let a_bw = add(&mut bin, f32s(&body_pos.iter().flat_map(|_| [1.0, 0.0, 0.0, 0.0]).collect::<Vec<f32>>()), 5126, body_pos.len(), "VEC4");
    let a_gp = add(&mut bin, f32s(&garment.iter().flat_map(|g| g.0).collect::<Vec<_>>()), 5126, garment.len(), "VEC3");
    let a_gj = add(&mut bin, garment.iter().flat_map(|g| [g.1, 0, 0, 0]).collect(), 5121, garment.len(), "VEC4");
    let a_gw = add(&mut bin, f32s(&garment.iter().flat_map(|_| [1.0, 0.0, 0.0, 0.0]).collect::<Vec<f32>>()), 5126, garment.len(), "VEC4");
    let nodes = json!([
        {"name":NAMES[0],"translation":[0,1,0],"children":[1,3]},
        {"name":NAMES[1],"children":[2]}, {"name":NAMES[2]},
        {"name":NAMES[3],"translation":[0.1,0,0],"children":[4]}, {"name":NAMES[4]},
        {"name":"Body","mesh":0,"skin":0}, {"name":"Skirt","mesh":1,"skin":0}
    ]);
    let doc = json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0,5,6]}], "nodes":nodes,
        "skins":[{"joints":[0,1,2,3,4],"inverseBindMatrices":a_ibm}],
        "materials":[{"name":"Body_00_SKIN"},{"name":"proto_skirt"}],
        "meshes":[
          {"primitives":[{"attributes":{"POSITION":a_bp,"JOINTS_0":a_bj,"WEIGHTS_0":a_bw},"indices":a_bi,"material":0}]},
          {"primitives":[{"attributes":{"POSITION":a_gp,"JOINTS_0":a_gj,"WEIGHTS_0":a_gw},"material":1}]}],
        "buffers":[{"byteLength":bin.len()}], "bufferViews":views, "accessors":accs
    });
    Glb { json: doc, bin }.to_bytes()
}

/// Closed cube centered at (0,1,0), half-extent 0.2 (winding irrelevant).
fn cube() -> (Vec<[f32; 3]>, Vec<u16>) {
    let mut p = vec![];
    for i in 0..8 { p.push([(i & 1) as f32 * 0.4 - 0.2, 1.0 + ((i >> 1) & 1) as f32 * 0.4 - 0.2, ((i >> 2) & 1) as f32 * 0.4 - 0.2]); }
    let q: [[u16; 4]; 6] = [[0, 1, 3, 2], [4, 5, 7, 6], [0, 1, 5, 4], [2, 3, 7, 6], [0, 2, 6, 4], [1, 3, 7, 5]];
    (p, q.iter().flat_map(|f| [f[0], f[1], f[2], f[0], f[2], f[3]]).collect())
}

fn model(ibm_shift: f32) -> Vec<u8> {
    let (p, i) = cube();
    // v0: outside (0.05 from face); v1: inside (on hips); v2: on the leg, moves inside when rotated; v3: on the leg, stays outside
    let g = [([0.1, 1.0, 0.25], 0u8), ([0.0, 1.0, 0.0], 0), ([0.1, 1.0, 0.25], 3), ([0.1, 1.0, 0.6], 3)];
    build(&p, &i, &g, ibm_shift)
}

fn poses() -> Vec<check::PoseDef> {
    check::parse_poses(&json!({
        "rest": {}, "hips_twist": {"J_Bip_C_Hips": [0,1,0,30]},
        "leg_raise_L": {"J_Bip_L_UpperLeg": [1,0,0,45]}
    })).unwrap()
}

#[test]
fn check_inside_outside_and_distances() {
    let glb = Glb::parse(&model(0.0)).unwrap();
    let r = check::run("m", &glb, "proto_skirt", "Body_00_SKIN", &poses()).unwrap();
    let p = &r["poses"];
    assert_eq!(p["rest"]["inside_indices"], json!([1]));
    assert!((p["rest"]["min_clearance_mm"].as_f64().unwrap() - 50.0).abs() < 1e-3);
    assert!((p["rest"]["deepest_mm"].as_f64().unwrap() - 200.0).abs() < 1e-3);
    // v2 rotates 45° about X to (0.1, 1-0.177, 0.177): inside, 23.2mm from the face
    assert_eq!(p["leg_raise_L"]["inside_indices"], json!([1, 2]));
    assert_eq!(p["leg_raise_L"]["inside_count"], 2);
    // Body is rigid on Hips, so hips_twist leaves inside/outside unchanged (v0, v1 are on Hips)
    assert_eq!(p["hips_twist"]["inside_indices"], json!([1]));
    assert_eq!(r["garment"], "proto_skirt");
}

#[test]
fn check_default_poses_need_nodes_and_sanity_gate() {
    let glb = Glb::parse(&model(0.0)).unwrap();
    assert!(check::run("m", &glb, "proto_skirt", "Body_00_SKIN", &check::default_poses()).is_ok());
    let bad = Glb::parse(&model(0.002)).unwrap(); // IBM off by 2mm
    assert!(matches!(check::run("m", &bad, "proto_skirt", "Body_00_SKIN", &poses()), Err(check::CheckError::Sanity(_))));
    let ok = Glb::parse(&model(0.0005)).unwrap(); // 0.5mm is tolerated
    assert!(check::run("m", &ok, "proto_skirt", "Body_00_SKIN", &poses()).is_ok());
}

#[test]
fn blend_roundtrip() {
    let input = model(0.0);
    let deltas = blend::parse_deltas(&json!([
        {"vertex": 0, "joint": "J_Bip_L_UpperLeg", "add": 0.25},
        {"vertex": 1, "joint": "J_Bip_L_UpperLeg", "add": 5.0}
    ])).unwrap();
    let out = blend::run(&input, "proto_skirt", &deltas).unwrap();
    let (a, b) = (Glb::parse(&input).unwrap(), Glb::parse(&out).unwrap());
    assert!(b.bin.starts_with(&a.bin));
    // Existing accessors are untouched
    let n_acc = a.json["accessors"].as_array().unwrap().len();
    assert_eq!(a.json["accessors"].as_array().unwrap()[..], b.json["accessors"].as_array().unwrap()[..n_acc]);
    let r = b.find_prim("proto_skirt").unwrap();
    let (j, _) = b.read_f64(b.attr(&r, "JOINTS_0").unwrap()).unwrap();
    let (w, _) = b.read_f64(b.attr(&r, "WEIGHTS_0").unwrap()).unwrap();
    assert_eq!((j[0], j[1], w[0], w[1]), (0.0, 3.0, 0.75, 0.25)); // +0.25 applied
    assert_eq!((j[4], j[5], w[4], w[5]), (3.0, 0.0, 0.9f32 as f64, 0.1f32 as f64)); // clamp at 0.9
    assert_eq!((j[8], w[8]), (3.0, 1.0)); // untouched vertex unchanged
    // check still runs on the blended file
    let g = Glb::parse(&out).unwrap();
    assert!(check::run("m", &g, "proto_skirt", "Body_00_SKIN", &poses()).is_ok());
    assert!(blend::run(&input, "proto_skirt", &blend::parse_deltas(&json!([{"vertex":99,"joint":"J_Bip_C_Hips","add":0.1}])).unwrap()).is_err());
    assert!(blend::run(&input, "proto_skirt", &blend::parse_deltas(&json!([{"vertex":0,"joint":"nope","add":0.1}])).unwrap()).is_err());
}

#[test]
#[ignore]
fn perf_20k_tris_5k_verts() {
    // UV sphere (~20k tris) + 5.5k-vertex garment, 5 poses
    let (nu, nv) = (100usize, 100usize);
    let mut p = vec![];
    for i in 0..=nv { for j in 0..nu {
        let (th, ph) = (std::f32::consts::PI * i as f32 / nv as f32, 2.0 * std::f32::consts::PI * j as f32 / nu as f32);
        p.push([0.3 * th.sin() * ph.cos(), 1.0 + 0.3 * th.cos(), 0.3 * th.sin() * ph.sin()]);
    }}
    let mut idx = vec![];
    for i in 0..nv { for j in 0..nu {
        let (a, b, c, d) = ((i * nu + j) as u16, (i * nu + (j + 1) % nu) as u16, ((i + 1) * nu + j) as u16, ((i + 1) * nu + (j + 1) % nu) as u16);
        idx.extend([a, b, c, b, d, c]);
    }}
    let g: Vec<([f32; 3], u8)> = (0..5504).map(|i| { let t = i as f32 * 0.37; ([0.3 * t.sin(), 1.0 + 0.3 * (t * 1.3).cos(), 0.3 * (t * 0.7).cos()], if i % 2 == 0 { 0 } else { 3 }) }).collect();
    let glb = Glb::parse(&build(&p, &idx, &g, 0.0)).unwrap();
    let t = std::time::Instant::now();
    let r = check::run("m", &glb, "proto_skirt", "Body_00_SKIN", &check::default_poses()).unwrap();
    eprintln!("tris={} elapsed={:?} rest_inside={}", idx.len() / 3, t.elapsed(), r["poses"]["rest"]["inside_count"]);
    let _: &Value = &r;
}
