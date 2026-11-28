use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use vrm_pen::{glb::Glb, meshfit};

fn tmp(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("meshfit-{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn f32s(v: &[f32]) -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() }

/// (mesh name, positions, triangle indices) -> GLB with one node per mesh.
fn build(meshes: &[(&str, Vec<[f32; 3]>, Vec<u32>)]) -> Vec<u8> {
    let (mut bin, mut views, mut accs, mut ms, mut nodes) = (vec![], vec![], vec![], vec![], vec![]);
    for (i, (name, pos, idx)) in meshes.iter().enumerate() {
        let mut add = |data: Vec<u8>, ct: u32, count: usize, ty: &str| -> usize {
            while bin.len() % 4 != 0 { bin.push(0); }
            views.push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":data.len()}));
            bin.extend(data);
            accs.push(json!({"bufferView":views.len()-1,"componentType":ct,"count":count,"type":ty}));
            accs.len() - 1
        };
        let p = add(f32s(&pos.concat()), 5126, pos.len(), "VEC3");
        let ix = add(idx.iter().flat_map(|v| v.to_le_bytes()).collect(), 5125, idx.len(), "SCALAR");
        ms.push(json!({"name": name, "primitives":[{"attributes":{"POSITION":p},"indices":ix}]}));
        nodes.push(json!({"mesh": i}));
    }
    let doc = json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":(0..nodes.len()).collect::<Vec<_>>()}],
        "nodes":nodes,"meshes":ms,"buffers":[{"byteLength":bin.len()}],"bufferViews":views,"accessors":accs});
    Glb { json: doc, bin }.to_bytes()
}

fn box_mesh(c: [f32; 3], h: [f32; 3]) -> (Vec<[f32; 3]>, Vec<u32>) {
    let pos = (0..8).map(|i| [c[0] + if i & 1 > 0 { h[0] } else { -h[0] }, c[1] + if i & 2 > 0 { h[1] } else { -h[1] }, c[2] + if i & 4 > 0 { h[2] } else { -h[2] }]).collect();
    let q: [[u32; 4]; 6] = [[0, 1, 3, 2], [4, 5, 7, 6], [0, 1, 5, 4], [2, 3, 7, 6], [0, 2, 6, 4], [1, 3, 7, 5]];
    (pos, q.iter().flat_map(|f| [f[0], f[1], f[2], f[0], f[2], f[3]]).collect())
}

fn sheet(path: &Path, w: u32, h: u32, r: (u32, u32, u32, u32)) {
    let img = image::RgbImage::from_fn(w, h, |x, y| if x >= r.0 && x <= r.2 && y >= r.1 && y <= r.3 { image::Rgb([10, 10, 10]) } else { image::Rgb([250, 250, 250]) });
    img.save(path).unwrap();
}

fn config(dir: &Path, tail: &str) -> PathBuf {
    for v in ["front", "side", "back"] {
        sheet(&dir.join(format!("sheet-{v}.png")), 200, 200, (50, 50, 150, 150));
    }
    let c = json!({
        "hair_mesh_prefix": "Hair001", "tail_mask": tail,
        "canvas": {"w": 200, "h": 200, "cx": 100.0, "cy": 100.0, "scale": 100.0, "centre_y": 1.0},
        "bg": [38, 40, 46], "fill": [240, 240, 240], "pivot": {"y": 1.60, "z": -0.06},
        "sheets": {"front": "sheet-front.png", "side": "sheet-side.png", "back": "sheet-back.png"},
        "eyes_front": {"model": [[80, 80], [120, 80]], "sheet": [[80, 80], [120, 80]]},
        "chin_front_sheet": 140,
        "eye_chin_side": {"model_eye": [80, 80], "model_chin": [80, 120], "sheet_eye": [80, 80], "sheet_chin": [80, 120]},
        "frame_back": {"sheet": [50, 150], "model": [50, 150]}
    });
    let p = dir.join("config.json");
    std::fs::write(&p, c.to_string()).unwrap();
    p
}

fn model(dir: &Path) -> PathBuf {
    // hair box spans exactly x,z in [-0.5,0.5], y in [0.5,1.5] (-> pixels 50..150 in every view);
    // a smaller "Body" box inside the hair silhouette goes through the static pre-render path
    let (hp, hi) = box_mesh([0.0, 1.0, 0.0], [0.5, 0.5, 0.5]);
    let (bp, bi) = box_mesh([0.0, 1.0, 0.0], [0.1, 0.1, 0.1]);
    let p = dir.join("hair.glb");
    std::fs::write(&p, build(&[("Body", bp, bi), ("Hair001_mesh", hp, hi)])).unwrap();
    p
}

fn run(dir: &Path, cfg: &Path, cands: Value, render_dir: Option<&Path>) -> Value {
    let c = dir.join("cands.json");
    std::fs::write(&c, cands.to_string()).unwrap();
    meshfit::run(&dir.join("hair.glb"), cfg, &c, render_dir).unwrap()
}

#[test]
fn base_widen_mirror_and_outputs() {
    let d = tmp("e2e");
    model(&d);
    std::fs::write(d.join("tail.txt"), "0 0 0 0\n0 0 0 0\n").unwrap();
    let cfg = config(&d, "tail.txt");
    let out = run(&d, &cfg, json!([{"name": "base"}, {"name": "w", "widen": 1.1}]), Some(&d.join("render")));
    assert_eq!(out[0], json!({"name": "base", "front": 1.0, "side": 1.0, "back": 1.0}));
    // widen shifts the hair box left by ~5 px in front view (IoU ~96/106; +-1 px depending on how f32
    // vertices truncate); z is untouched (side) and the back view is translation-invariant (column trim)
    let f = out[1]["front"].as_f64().unwrap();
    assert!((0.88..0.92).contains(&f), "{f}");
    assert_eq!((&out[1]["side"], &out[1]["back"]), (&json!(1.0), &json!(1.0)));
    for v in ["front", "side", "back"] {
        let img = image::open(d.join(format!("render/w-{v}.png"))).unwrap().to_rgb8();
        assert_eq!(img.get_pixel(0, 0).0, [38, 40, 46]);
        assert_eq!(img.get_pixel(100, 100).0, [240, 240, 240]);
    }
}

#[test]
fn tail_mask_npy_changes_result() {
    let d = tmp("tail");
    model(&d);
    // tail = vertices with x > 0 (odd indices); fraction 0.5 keeps the component non-tail
    let body: Vec<u8> = (0..8).map(|i| (i & 1) as u8).collect();
    let mut h = b"{'descr': '|b1', 'fortran_order': False, 'shape': (8,), }".to_vec();
    while (10 + h.len() + 1) % 64 != 0 { h.push(b' '); }
    h.push(b'\n');
    let mut npy = b"\x93NUMPY\x01\x00".to_vec();
    npy.extend((h.len() as u16).to_le_bytes());
    npy.extend(h);
    npy.extend(body);
    std::fs::write(d.join("tail.npy"), npy).unwrap();
    let cfg = config(&d, "tail.npy");
    let out = run(&d, &cfg, json!([{"name": "m", "mirror": true}]), None);
    // every hair vertex ends up at x = -0.5: the hair collapses to a line and the inner body box wins
    assert!(out[0]["front"].as_f64().unwrap() < 0.1, "{out}");
}

#[test]
fn errors() {
    let d = tmp("err");
    model(&d);
    std::fs::write(d.join("tail.txt"), "0 0 0").unwrap(); // wrong length
    let cfg = config(&d, "tail.txt");
    let c = d.join("cands.json");
    std::fs::write(&c, "[{\"name\":\"a\"}]").unwrap();
    let e = meshfit::run(&d.join("hair.glb"), &cfg, &c, None).unwrap_err();
    assert!(e.contains("3 entries"), "{e}");
}

/// Layered grid (`layers` shells at different z) over [x0,x1] x [y0,y1]; returns (positions, indices).
fn shells(n: usize, layers: usize, (x0, x1): (f32, f32), (y0, y1): (f32, f32), z0: f32, dz: f32) -> (Vec<[f32; 3]>, Vec<u32>) {
    let (mut pos, mut idx) = (vec![], vec![]);
    for l in 0..layers {
        let base = pos.len() as u32;
        for j in 0..=n {
            for i in 0..=n {
                let (u, v) = (i as f32 / n as f32, j as f32 / n as f32);
                pos.push([x0 + (x1 - x0) * u, y0 + (y1 - y0) * v, z0 + dz * l as f32 + ((i * 7 + j * 3) % 11) as f32 * 0.001]);
            }
        }
        for j in 0..n {
            for i in 0..n {
                let a = base + (j * (n + 1) + i) as u32;
                idx.extend([a, a + 1, a + n as u32 + 1, a + 1, a + n as u32 + 2, a + n as u32 + 1]);
            }
        }
    }
    (pos, idx)
}

#[test]
#[ignore]
fn perf_100_candidates() {
    // Closer to the real fixture: large static silhouette (head + body), a layered hair shell
    // (~23k vertices, ~46k triangles, overdraw ~2x), 900x496 canvas and big sheets.
    let d = tmp("perf");
    let (bp, bi) = shells(300, 1, (-0.30, 0.30), (0.0, 1.55), 0.0, 0.0); // 180k static tris
    let env = |k: &str, d: usize| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let (hn, hl) = (env("HAIR_N", 107), env("HAIR_LAYERS", 2));
    let (hp, hi) = shells(hn, hl, (-0.38, 0.38), (1.15, 1.80), -0.06, 0.12 / (hl.max(2) - 1) as f32);
    let n = hp.len();
    std::fs::write(d.join("hair.glb"), build(&[("Body", bp, bi), ("Hair001", hp, hi)])).unwrap();
    // tail = the lower 30% of each layer's vertices (by index within the layer) ~ a contiguous region
    let per = n / hl;
    std::fs::write(d.join("tail.txt"), (0..n).map(|i| if (i % per) * 10 >= per * 7 { "1" } else { "0" }).collect::<Vec<_>>().join(" ")).unwrap();
    let cfg = config(&d, "tail.txt");
    let mut c: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
    c["canvas"] = json!({"w": 900, "h": 496, "cx": 450.0, "cy": 248.0, "scale": 942.4, "centre_y": 1.4});
    c["eyes_front"] = json!({"model": [[410, 217], [489, 219]], "sheet": [[166, 179], [224, 176]]});
    c["chin_front_sheet"] = json!(245);
    c["eye_chin_side"] = json!({"model_eye": [498, 218], "model_chin": [492, 289], "sheet_eye": [226, 189], "sheet_chin": [238, 246]});
    c["frame_back"] = json!({"sheet": [47, 268], "model": [36, 314]});
    for v in ["front", "side", "back"] { sheet(&d.join(format!("sheet-{v}.png")), env("SHEET_W", 520) as u32, env("SHEET_H", 320) as u32, (60, 20, 460, 300)); }
    std::fs::write(&cfg, c.to_string()).unwrap();
    let cands: Vec<Value> = (0..100).map(|i| json!({"name": format!("c{i}"), "pitch": -(i as f64) * 0.4, "mirror": i % 2 == 0, "widen": 1.0 + i as f64 * 0.002, "lengthen": 1.1})).collect();
    let t = std::time::Instant::now();
    let out = run(&d, &cfg, Value::Array(cands.clone()), None);
    eprintln!("100 candidates (incl. load): {:?}", t.elapsed());
    // determinism guard for optimizations: scores of this run, printed as a checksum
    let sum: f64 = out.as_array().unwrap().iter().map(|r| r["front"].as_f64().unwrap() + 3.0 * r["side"].as_f64().unwrap() + 7.0 * r["back"].as_f64().unwrap()).sum();
    eprintln!("score checksum: {sum:.6}");
}
