use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};
use serde_json::json;
use vrm_pen::{glb::Glb, render};

struct P {
    name: &'static str,
    pos: Vec<[f32; 3]>,
    uv: Vec<[f32; 2]>,
    idx: Vec<u32>,
    tex: Option<(u32, u32, Vec<u8>)>,
    blend: bool,
    joint: Option<u8>,
}

fn f32s(v: &[f32]) -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() }

fn png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    PngEncoder::new(&mut o).write_image(rgba, w, h, ExtendedColorType::Rgba8).unwrap();
    o
}

fn quad(x0: f32, x1: f32, y0: f32, y1: f32, z: f32) -> (Vec<[f32; 3]>, Vec<[f32; 2]>, Vec<u32>) {
    let pos = vec![[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]];
    let uv = pos.iter().map(|p| [p[0] + 0.5, 1.0 - p[1]]).collect();
    (pos, uv, vec![0, 1, 2, 0, 2, 3])
}

fn p(name: &'static str, g: (Vec<[f32; 3]>, Vec<[f32; 2]>, Vec<u32>), tex: Option<(u32, u32, Vec<u8>)>, blend: bool) -> P {
    P { name, pos: g.0, uv: g.1, idx: g.2, tex, blend, joint: None }
}

fn build(prims: &[P]) -> Glb { build_ex(prims, false) }

/// `reverse_nodes`: list the mesh nodes in reverse order, so node order differs from meshes order.
fn build_ex(prims: &[P], reverse_nodes: bool) -> Glb {
    let mut bin: Vec<u8> = vec![];
    let (mut views, mut accs) = (vec![], vec![]);
    let mut add = |bin: &mut Vec<u8>, views: &mut Vec<serde_json::Value>, accs: &mut Vec<serde_json::Value>, data: Vec<u8>, ct: u32, count: usize, ty: &str| -> usize {
        while bin.len() % 4 != 0 { bin.push(0); }
        views.push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":data.len()}));
        bin.extend(data);
        accs.push(json!({"bufferView":views.len()-1,"componentType":ct,"count":count,"type":ty}));
        accs.len() - 1
    };
    let ident: Vec<f32> = (0..2).flat_map(|_| [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.]).collect();
    let a_ibm = add(&mut bin, &mut views, &mut accs, f32s(&ident), 5126, 2, "MAT4");
    let mut nodes = vec![json!({"name":"J_Bip_L_UpperArm"}), json!({"name":"J_Bip_R_UpperArm"})];
    let (mut meshes, mut mats, mut texs, mut imgs) = (vec![], vec![], vec![], vec![]);
    let mut mesh_nodes = vec![];
    for (i, pr) in prims.iter().enumerate() {
        let n = pr.pos.len();
        let mut attrs = json!({
            "POSITION": add(&mut bin, &mut views, &mut accs, f32s(&pr.pos.concat()), 5126, n, "VEC3"),
            "TEXCOORD_0": add(&mut bin, &mut views, &mut accs, f32s(&pr.uv.concat()), 5126, n, "VEC2"),
        });
        if let Some(j) = pr.joint {
            attrs["JOINTS_0"] = json!(add(&mut bin, &mut views, &mut accs, (0..n).flat_map(|_| [j, 0, 0, 0]).collect(), 5121, n, "VEC4"));
            attrs["WEIGHTS_0"] = json!(add(&mut bin, &mut views, &mut accs, f32s(&(0..n).flat_map(|_| [1., 0., 0., 0.]).collect::<Vec<f32>>()), 5126, n, "VEC4"));
        }
        let ia = add(&mut bin, &mut views, &mut accs, pr.idx.iter().flat_map(|v| v.to_le_bytes()).collect(), 5125, pr.idx.len(), "SCALAR");
        let mut mat = json!({"name": pr.name});
        if let Some((w, h, rgba)) = &pr.tex {
            let data = png(*w, *h, rgba);
            while bin.len() % 4 != 0 { bin.push(0); }
            views.push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":data.len()}));
            bin.extend(data);
            imgs.push(json!({"bufferView": views.len()-1, "mimeType":"image/png"}));
            texs.push(json!({"source": imgs.len()-1}));
            mat["pbrMetallicRoughness"] = json!({"baseColorTexture":{"index": texs.len()-1}});
        }
        if pr.blend { mat["alphaMode"] = json!("BLEND"); }
        mats.push(mat);
        meshes.push(json!({"primitives":[{"attributes":attrs,"indices":ia,"material":i}]}));
        let mut node = json!({"name": format!("mesh{i}"), "mesh": i});
        if pr.joint.is_some() { node["skin"] = json!(0); }
        mesh_nodes.push(node);
    }
    if reverse_nodes { mesh_nodes.reverse(); }
    nodes.extend(mesh_nodes);
    let doc = json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":(0..nodes.len()).collect::<Vec<_>>()}],
        "nodes":nodes,"skins":[{"joints":[0,1],"inverseBindMatrices":a_ibm}],"materials":mats,"meshes":meshes,
        "textures":texs,"images":imgs,"buffers":[{"byteLength":bin.len()}],"bufferViews":views,"accessors":accs});
    Glb::parse(&Glb { json: doc, bin }.to_bytes()).unwrap()
}

fn px(img: &image::RgbImage, x: u32, y: u32) -> [i32; 3] { let p = img.get_pixel(x, y).0; [p[0] as i32, p[1] as i32, p[2] as i32] }
fn near(a: [i32; 3], b: [i32; 3]) -> bool { (0..3).all(|i| (a[i] - b[i]).abs() <= 1) }

fn scene() -> Glb {
    // 2x2 texture: TL red, TR green, BL blue, BR white
    let t = vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];
    let iris = |name, dx: f32| P {
        name, pos: vec![[dx - 0.01, 0.5, 0.2], [dx + 0.01, 0.5, 0.2], [dx, 0.52, 0.2]], uv: vec![[0.5, 0.5]; 3], idx: vec![0, 1, 2],
        tex: Some((1, 1, vec![255, 255, 0, 255])), blend: false, joint: None,
    };
    build(&[
        p("Untextured", quad(-0.5, 0.5, -0.5, 1.5, -0.5), None, false), // only stretches the y-range
        p("Skin", quad(-0.5, 0.5, 0.0, 1.0, 0.0), Some((2, 2, t)), false),
        p("BlendFront", quad(-0.5, 0.0, 0.0, 1.0, 0.1), Some((1, 1, vec![255, 0, 0, 128])), true),
        p("BlendBehind", quad(0.0, 0.5, 0.0, 1.0, -0.1), Some((1, 1, vec![255, 0, 0, 128])), true),
        iris("EyeIris_L", -0.03),
        iris("EyeIris_R", 0.03),
    ])
}

#[test]
fn front_view_pixels_and_passes() {
    let m = render::load(&scene()).unwrap();
    assert_eq!((m.ymin, m.ymax), (-0.5, 1.5)); // untextured prim counts for the range
    let views = render::render_all(&m).unwrap();
    assert_eq!(views.iter().map(|v| v.0).collect::<Vec<_>>(), ["front", "back", "side", "face"]);
    let front = &views[0].1;
    assert_eq!((front.width(), front.height()), (640, 1024));
    assert_eq!(px(front, 10, 10), [237, 237, 239]); // background; untextured prim not drawn
    assert_eq!(px(front, 200, 400), [0, 255, 0]); // +x is screen-left; blend-behind rejected by the depth rule
    assert!(near(px(front, 440, 600), [128, 0, 127]), "{:?}", px(front, 440, 600)); // blue blended with 50% red
    let back = &views[1].1;
    // back view: x is mirrored and depth = -z, so the z=-0.1 blend quad is now in front and does composite
    assert!(near(px(back, 440, 400), [128, 127, 0]), "{:?}", px(back, 440, 400));
    let face = &views[3].1;
    assert_eq!((face.width(), face.height()), (1024, 1024));
    assert_eq!(px(face, 592, 353), [255, 255, 0]); // left iris centroid; blend prim at z=0.1 is behind iris (z=0.2)
}

#[test]
fn prims_drawn_in_meshes_array_order_not_node_order() {
    let solid = |name, c: [u8; 3]| p(name, quad(-0.5, 0.5, 0.0, 1.0, 0.0), Some((1, 1, vec![c[0], c[1], c[2], 255])), false);
    let iris = |name, dx: f32| P {
        name, pos: vec![[dx - 0.01, 0.5, 0.2], [dx + 0.01, 0.5, 0.2], [dx, 0.52, 0.2]], uv: vec![[0.5, 0.5]; 3], idx: vec![0, 1, 2],
        tex: Some((1, 1, vec![255, 255, 0, 255])), blend: false, joint: None,
    };
    // Same depth: the first drawn wins (strict z > depth). meshes[0] = red, meshes[1] = blue.
    let prims = [solid("Red", [255, 0, 0]), solid("Blue", [0, 0, 255]), iris("EyeIris_L", -0.03), iris("EyeIris_R", 0.03)];
    for reverse in [false, true] {
        let m = render::load(&build_ex(&prims, reverse)).unwrap();
        let front = &render::render_all(&m).unwrap()[0].1;
        assert_eq!(px(front, 320, 512), [255, 0, 0], "reverse_nodes={reverse}");
    }
}

#[test]
fn arm_pose_applied_before_range() {
    let tri = |j| P { name: "Arm", pos: vec![[1.0, 0.0, 0.0], [1.5, 0.0, 0.0], [1.0, 0.1, 0.0]], uv: vec![[0.0, 0.0]; 3], idx: vec![0, 1, 2],
        tex: Some((1, 1, vec![9, 9, 9, 255])), blend: false, joint: Some(j) };
    let m = render::load(&build(&[tri(0), tri(1)])).unwrap();
    // L: Rz(-1.43) maps (1.5,0,0) to y = -1.5*sin(1.43); R: Rz(+1.43) maps it to +1.5*sin(1.43)
    assert!((m.ymin + 1.5 * 1.43f64.sin()).abs() < 1e-5, "{}", m.ymin);
    assert!((m.ymax - 1.5 * 1.43f64.sin()).abs() < 1e-5, "{}", m.ymax);
}

#[test]
fn face_view_requires_iris() {
    let (g, uv, idx) = quad(-0.5, 0.5, 0.0, 1.0, 0.0);
    let m = render::load(&build(&[P { name: "Skin", pos: g, uv, idx, tex: Some((1, 1, vec![1, 2, 3, 255])), blend: false, joint: None }])).unwrap();
    assert!(render::render_all(&m).is_err());
}

#[test]
#[ignore]
fn perf_180k_tris_2k_texture() {
    let n = 300usize;
    let mut pos = vec![];
    for j in 0..=n { for i in 0..=n { pos.push([i as f32 / n as f32 - 0.5, j as f32 / n as f32, 0.0]); } }
    let uv = pos.iter().map(|p| [p[0] + 0.5, 1.0 - p[1]]).collect();
    let mut idx = vec![];
    for j in 0..n { for i in 0..n { let a = (j * (n + 1) + i) as u32; idx.extend([a, a + 1, a + n as u32 + 1, a + 1, a + n as u32 + 2, a + n as u32 + 1]); } }
    let tex: Vec<u8> = (0..2048u32 * 2048 * 4).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8 | if i % 4 == 3 { 255 } else { 0 }).collect();
    let iris = |name, dx: f32| P { name, pos: vec![[dx - 0.01, 0.5, 0.2], [dx + 0.01, 0.5, 0.2], [dx, 0.52, 0.2]], uv: vec![[0.5, 0.5]; 3], idx: vec![0, 1, 2], tex: Some((1, 1, vec![255, 255, 0, 255])), blend: false, joint: None };
    let glb = build(&[P { name: "Skin", pos, uv, idx, tex: Some((2048, 2048, tex)), blend: false, joint: None }, iris("EyeIris_L", -0.03), iris("EyeIris_R", 0.03)]);
    let t = std::time::Instant::now();
    let m = render::load(&glb).unwrap();
    let t1 = t.elapsed();
    render::render_all(&m).unwrap();
    eprintln!("load={:?} total={:?}", t1, t.elapsed());
}
