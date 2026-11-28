use serde_json::{json, Value};
use std::path::Path;
use image::GenericImageView;
use vrm_pen::glb::Glb;
use vrm_pen::skirtgen::{self, Config};

fn f32s(v: &[f32]) -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() }

/// Open cylinder (radius `r`, axis through (0, *, 0.008), y in [y0, y1], `facets` facets); facets in
/// `skip` are removed (a gap in the contour).
fn cylinder(r: f32, y0: f32, y1: f32, facets: usize, rows: usize, skip: std::ops::Range<usize>) -> (Vec<[f32; 3]>, Vec<u32>) {
    let mut pos = vec![];
    for k in 0..=rows {
        for i in 0..facets {
            let th = 2.0 * std::f32::consts::PI * i as f32 / facets as f32;
            pos.push([th.sin() * r, y0 + (y1 - y0) * k as f32 / rows as f32, 0.008 + th.cos() * r]);
        }
    }
    let mut idx = vec![];
    for k in 0..rows {
        for i in 0..facets {
            if skip.contains(&i) { continue; }
            let (a, b) = ((k * facets + i) as u32, (k * facets + (i + 1) % facets) as u32);
            let (c, d) = (a + facets as u32, b + facets as u32);
            idx.extend([a, b, c, b, d, c]);
        }
    }
    (pos, idx)
}

fn base_glb(hips_y: f32, body: (Vec<[f32; 3]>, Vec<u32>)) -> Glb {
    let mut bin = vec![];
    let mut views = vec![];
    let mut accs = vec![];
    let mut add = |bin: &mut Vec<u8>, data: Vec<u8>, ct: u32, count: usize, ty: &str| -> usize {
        while bin.len() % 4 != 0 { bin.push(0); }
        views.push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":data.len()}));
        bin.extend(data);
        accs.push(json!({"bufferView":views.len()-1,"componentType":ct,"count":count,"type":ty}));
        accs.len() - 1
    };
    let p = add(&mut bin, f32s(&body.0.concat()), 5126, body.0.len(), "VEC3");
    let i = add(&mut bin, body.1.iter().flat_map(|v| v.to_le_bytes()).collect(), 5125, body.1.len(), "SCALAR");
    let doc = json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,1]}],
        "nodes":[{"name":"J_Bip_C_Hips","translation":[0,hips_y,0]},{"name":"Body","mesh":0}],
        "materials":[{"name":"Body_00_SKIN"}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":p},"indices":i,"material":0}]}],
        "buffers":[{"byteLength":bin.len()}],"bufferViews":views,"accessors":accs});
    Glb::parse(&Glb { json: doc, bin }.to_bytes()).unwrap()
}

fn config(extra: Value) -> Config {
    let mut c = json!({
        "skin_material_substr": "Body_00_SKIN", "template_material": "T", "hide_prims": ["A"],
        "top": 1.030, "hem": 0.518, "ring_step": 0.012, "segments": 128, "centre": [0.0, 0.008],
        "ease_profile": [[0.518, 0.060], [0.60, 0.038], [0.70, 0.022], [0.80, 0.012], [0.88, 0.009], [0.92, 0.010], [0.97, 0.010], [1.03, 0.011]],
        "ease_scale": 1.0, "front_ease": 0.0, "wave": [[3, 0.0042], [5, 0.0026], [8, 0.0014]],
        "wave_fade_top": 0.593, "hips_ref": 0.841
    });
    for (k, v) in extra.as_object().unwrap() { c[k] = v.clone(); }
    Config::parse(&c).unwrap()
}

fn ease(y: f64) -> f64 {
    let p = [[0.518, 0.060], [0.60, 0.038], [0.70, 0.022], [0.80, 0.012], [0.88, 0.009], [0.92, 0.010], [0.97, 0.010], [1.03, 0.011]];
    for w in p.windows(2) { if y <= w[1][0] { return w[0][1] + (w[1][1] - w[0][1]) * (y - w[0][0]) / (w[1][0] - w[0][0]); } }
    p[7][1]
}

fn radius(p: [f32; 3]) -> f64 { (p[0] as f64).hypot(p[2] as f64 - 0.008) }

fn body(r: f32) -> Glb { base_glb(0.841, cylinder(r, 0.3, 1.2, 96, 40, 0..0)) }

fn gen(g: &Glb, c: &Config) -> skirtgen::Mesh {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("skirtgen");
    skirtgen::run(g, c, &d).unwrap().mesh
}

#[test]
fn ring_count_radius_uv_and_wave() {
    let m = gen(&body(0.10), &config(json!({})));
    assert_eq!(m.pos.len(), 43 * 128); // 5504 vertices for the Raimu config
    assert_eq!(m.idx.len(), 42 * 128 * 2); // 10752 triangles = 32256 flat indices
    for (k, ring) in m.pos.chunks(128).enumerate() {
        let y = 0.518 + 0.012 * k as f64;
        for p in ring {
            let (r, want) = (radius(*p), 0.10 + ease(y));
            // the guard never lets the radius go below body + ease; smoothing may add a little at ease kinks
            assert!(r >= want - 1.5e-3 && r <= want + 3e-3, "ring {k}: r={r} want={want}");
        }
        // wave only below wave_fade_top (0.593): above it the ring is flat
        if y >= 0.593 { assert!(ring.iter().all(|p| (p[1] as f64 - y).abs() < 1e-6), "ring {k} not flat"); }
    }
    assert!(m.pos[..128].iter().any(|p| (p[1] as f64 - 0.518).abs() > 1e-4)); // hem ring is waved
    assert_eq!((m.uv[0], m.uv[1], m.uv[128]), ([0.0, 0.0], [1.0 / 128.0, 0.0], [0.0, 0.012 / 0.512]));
    assert!(m.uv.iter().all(|u| (0.0..1.0).contains(&u[1])));
}

#[test]
fn normals_point_inward_as_generated() {
    // the generated winding is flipped by the assembler (flip_winding: true), so normals face the axis
    let m = gen(&body(0.10), &config(json!({})));
    let (p, n) = (m.pos[10 * 128 + 20], m.nrm[10 * 128 + 20]);
    let out = [p[0] as f64, p[2] as f64 - 0.008];
    assert!(n[0] as f64 * out[0] + n[2] as f64 * out[1] < 0.0, "{n:?}");
    assert!((n[0].powi(2) + n[1].powi(2) + n[2].powi(2) - 1.0).abs() < 1e-5);
}

#[test]
fn heights_scale_with_hips() {
    // hips at half the reference height: anchors scale by 0.5, the ease amount does not
    let g = base_glb(0.4205, cylinder(0.10, 0.05, 0.7, 96, 40, 0..0));
    let m = gen(&g, &config(json!({"wave": []})));
    assert_eq!(m.pos.len(), 22 * 128); // (0.515 - 0.259) / 0.012 -> 22 rings
    assert!((m.pos[0][1] as f64 - 0.259).abs() < 1e-6);
    let r0 = radius(m.pos[0]);
    assert!((r0 - 0.16).abs() < 2e-3, "hem radius {r0}"); // 0.10 + ease at the (scaled) hem = 0.060
}

#[test]
fn contour_gap_is_filled() {
    // 12 of 96 facets removed (a "leg gap"): the ring must still be round
    let g = base_glb(0.841, cylinder(0.10, 0.3, 1.2, 96, 40, 10..22));
    let m = gen(&g, &config(json!({"wave": []})));
    for ring in m.pos.chunks(128) {
        let (lo, hi) = ring.iter().map(|p| radius(*p)).fold((f64::MAX, 0f64), |a, r| (a.0.min(r), a.1.max(r)));
        assert!(hi - lo < 4e-3, "ring not round: {lo}..{hi}");
    }
}

#[test]
fn too_little_coverage_is_an_error() {
    let g = base_glb(0.841, cylinder(0.10, 0.3, 1.2, 96, 40, 20..96)); // only 20 facets left
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("skirtgen-err");
    assert!(skirtgen::run(&g, &config(json!({})), &d).unwrap_err().contains("bins covered"));
}

#[test]
fn front_ease_only_widens_the_front_in_its_band() {
    let (g, plain) = (body(0.10), gen(&body(0.10), &config(json!({"wave": []}))));
    let wide = gen(&g, &config(json!({"wave": [], "front_ease": 0.012})));
    let at = |m: &skirtgen::Mesh, y: f64, i: usize| radius(m.pos[((y - 0.518) / 0.012).round() as usize * 128 + i]);
    assert!((at(&wide, 0.806, 0) - at(&plain, 0.806, 0) - 0.012).abs() < 5e-4); // front, in band
    assert!((at(&wide, 0.806, 64) - at(&plain, 0.806, 64)).abs() < 5e-4); // back
    assert!((at(&wide, 0.578, 0) - at(&plain, 0.578, 0)).abs() < 1e-9); // below the band (y < 0.66)
}

#[test]
fn outputs_are_written_and_numpy_readable_layout() {
    let g = body(0.10);
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("skirtgen-out");
    let out = skirtgen::run(&g, &config(json!({})), &d).unwrap();
    for f in ["geom.npz", "skirt-tex.png", "spec.json"] { assert!(d.join(f).exists(), "{f}"); }
    assert_eq!(out.spec["items"][0]["flip_winding"], json!(true));
    assert!(Path::new(out.spec["items"][0]["npz"].as_str().unwrap()).is_absolute());
    assert!(Path::new(out.spec["items"][0]["texture_png"].as_str().unwrap()).is_absolute());
    assert_eq!(out.spec["hide_prims"], json!(["A"]));
    let z = std::fs::read(d.join("geom.npz")).unwrap();
    assert_eq!(&z[..4], b"PK\x03\x04");
    assert_eq!(&z[z.len() - 22..z.len() - 18], b"PK\x05\x06");
    assert_eq!(u16::from_le_bytes([z[z.len() - 12], z[z.len() - 11]]), 15); // belt and buckle are on by default
}

#[test]
fn contour_median_window_trails_the_bin() {
    // reference: pad the last 9 values in front and take [i, i+9) -> bins i-9..i-1; then a centred mean of 5
    let raw: Vec<f64> = (0..128).map(|i| i as f64).collect();
    let sm = skirtgen::smooth_contour(&raw);
    for i in 12..120 {
        assert_eq!(sm[i], i as f64 - 5.0, "bin {i}"); // median of i-9..i-1 is i-5; the centred mean keeps it
    }
    assert_eq!(skirtgen::smooth_height(&[vec![0.0], vec![3.0], vec![6.0], vec![9.0], vec![12.0]]).concat(), vec![1.5, 3.0, 6.0, 9.0, 10.5]);
}

#[test]
fn front_ease_band_is_not_scaled_by_hips() {
    let g = base_glb(0.4205, cylinder(0.10, 0.05, 0.7, 96, 40, 0..0));
    let plain = gen(&g, &config(json!({"wave": []})));
    let wide = gen(&g, &config(json!({"wave": [], "front_ease": 0.012})));
    // rings span y 0.259..0.515, entirely below the unscaled band (0.66..0.99): no ring may change.
    // (If the band were scaled by 0.5 it would be 0.33..0.495 and the upper rings would widen.)
    let max_diff = (0..22).map(|k| (radius(wide.pos[k * 128]) - radius(plain.pos[k * 128])).abs()).fold(0.0, f64::max);
    assert!(max_diff < 1e-9, "{max_diff}");
}

#[test]
fn belt_and_buckle_follow_the_reference_layout() {
    let g = body(0.10);
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("skirtgen-belt");
    let out = skirtgen::run(&g, &config(json!({})), &d).unwrap(); // defaults: belt_y0 0.918, belt_y1 0.962
    let items = out.spec["items"].as_array().unwrap();
    let flips: Vec<_> = items.iter().map(|i| (i["name"].as_str().unwrap(), i["flip_winding"].as_bool().unwrap())).collect();
    assert_eq!(flips, [("skirt", true), ("belt", true), ("buckle", false)]);
    for f in ["belt-tex.png", "buckle-tex.png", "skirt-tex.png"] { assert!(d.join(f).exists(), "{f}"); }
    assert_eq!(image::open(d.join("belt-tex.png")).unwrap().dimensions(), (1024, 256));
    assert_eq!(image::open(d.join("buckle-tex.png")).unwrap().dimensions(), (256, 256));
    let z = std::fs::read(d.join("geom.npz")).unwrap();
    assert_eq!(u16::from_le_bytes([z[z.len() - 12], z[z.len() - 11]]), 15); // 3 x (pos, nrm, uv, idx, base)
}

#[test]
fn belt_buckle_geometry_numbers() {
    use skirtgen::{belt_geometry, buckle_geometry};
    // a perfectly round loop of radius 0.12 at every height
    let loop_at = |_: f64| -> Result<(Vec<f64>, Vec<f64>), String> {
        Ok(((0..128).map(|i| 2.0 * std::f64::consts::PI * i as f64 / 128.0).collect(), vec![0.12; 128]))
    };
    let (belt, front_outer) = belt_geometry(&loop_at, [0.925, 0.955], 0.008, 128).unwrap();
    assert_eq!((belt.pos.len(), belt.idx.len() * 3), (5 * 128, 3072));
    assert!((front_outer - (0.008 + 0.12 + 0.006)).abs() < 1e-12);
    // row radii: 0.12 + (0.0015, 0.0055, 0.0060, 0.0055, 0.0015); heights Y0, Y0, 0.940, Y1, Y1; v = 0, .2, .5, .8, 1
    for (r, (off, y, v)) in [(0.0015, 0.925, 0.0), (0.0055, 0.925, 0.2), (0.0060, 0.940, 0.5), (0.0055, 0.955, 0.8), (0.0015, 0.955, 1.0)].into_iter().enumerate() {
        let (p, uv) = (belt.pos[r * 128 + 32], belt.uv[r * 128 + 32]); // theta = pi/2: +x
        assert!(((p[0] as f64) - (0.12 + off)).abs() < 1e-6 && (p[1] as f64 - y).abs() < 1e-6 && (uv[1] as f64 - v).abs() < 1e-6, "row {r}");
    }
    let b = buckle_geometry(front_outer);
    assert_eq!((b.pos.len(), b.idx.len() * 3), (1 + 10 + 1 + 10 + 40, 120));
    let (z1, z0) = (front_outer + 0.0015, front_outer + 0.0015 - 0.006);
    assert!((b.pos[0][2] as f64 - z1).abs() < 1e-6 && (b.pos[11][2] as f64 - z0).abs() < 1e-6);
    // star tips at +-0.030 (outer), points up first: vertex 1 is at angle pi/2
    assert!((b.pos[1][1] as f64 - (0.940 + 0.030)).abs() < 1e-6 && b.pos[1][0].abs() < 1e-6);
}

#[test]
fn belt_can_be_disabled_and_follows_the_skirt() {
    let g = body(0.10);
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("skirtgen-nobelt");
    let off = skirtgen::run(&g, &config(json!({"belt": false})), &d).unwrap();
    assert!(off.belt.is_none() && off.buckle.is_none() && off.spec["items"].as_array().unwrap().len() == 1);
    let d2 = Path::new(env!("CARGO_TARGET_TMPDIR")).join("skirtgen-belt2");
    let out = skirtgen::run(&g, &config(json!({"wave": []})), &d2).unwrap();
    let (belt, buckle) = (out.belt.unwrap(), out.buckle.unwrap());
    // skirt radius at y = 0.940 by interpolation between rings (no wave); belt middle row = that + 6 mm
    let ring = |k: usize| (radius(out.mesh.pos[k * 128]), out.mesh.pos[k * 128][1] as f64);
    let k = ((0.940 - 0.518) / 0.012) as usize;
    let ((r0, y0), (r1, y1)) = (ring(k), ring(k + 1));
    let r_skirt = r0 + (r1 - r0) * (0.940 - y0) / (y1 - y0);
    let r_belt = radius(belt.pos[2 * 128]);
    assert!((r_belt - (r_skirt + 0.006)).abs() < 5e-4, "belt {r_belt} skirt {r_skirt}");
    assert!((belt.pos[2 * 128][1] as f64 - 0.940).abs() < 1e-6);
    assert!((belt.pos[0][1] as f64 - 0.918).abs() < 1e-6 && (belt.pos[4 * 128][1] as f64 - 0.962).abs() < 1e-6);
    // buckle front face z = cz + r(0.94, theta=0) + 0.006 + 0.0015
    let z1 = buckle.pos[0][2] as f64;
    assert!((z1 - (0.008 + r_skirt + 0.006 + 0.0015)).abs() < 5e-4, "{z1}");
}

#[test]
fn seam_angle_bins() {
    use skirtgen::angle_bin;
    assert_eq!(angle_bin(0.0, 1.0, 128), 0);
    assert_eq!(angle_bin(-0.0, 1.0, 128), 0);
    assert_eq!(angle_bin(1e-18, 1.0, 128), 0);
    assert_eq!(angle_bin(-1e-18, 1.0, 128), 0); // theta rounds to exactly 2pi -> wraps to bin 0
    assert_eq!(angle_bin(-1e-6, 1.0, 128), 127); // genuinely just below 2pi
    assert_eq!(angle_bin(1.0, 0.0, 128), 32); // +x is pi/2
    assert_eq!(angle_bin(0.0, -1.0, 128), 64);
}

#[test]
fn skirt_normals_are_area_weighted() {
    // recompute: sum of un-normalized face cross products per vertex, then normalize
    let m = gen(&body(0.10), &config(json!({})));
    let mut acc = vec![[0f64; 3]; m.pos.len()];
    for t in &m.idx {
        let p = t.map(|i| m.pos[i as usize].map(|v| v as f64));
        let (e1, e2) = ([0, 1, 2].map(|a| p[1][a] - p[0][a]), [0, 1, 2].map(|a| p[2][a] - p[0][a]));
        let f = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
        for &i in t { for a in 0..3 { acc[i as usize][a] += f[a]; } }
    }
    for (i, v) in acc.iter().enumerate() {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        for a in 0..3 { assert!((m.nrm[i][a] as f64 - v[a] / l).abs() < 1e-6, "vertex {i}"); }
    }
}

#[test]
fn polar_loop_radius_gap_fill_and_errors() {
    use skirtgen::polar_loop;
    let m = gen(&body(0.10), &config(json!({"wave": [], "belt": false})));
    let r_at = |y: f64| { // ring radius interpolated at y
        let k = ((y - 0.518) / 0.012) as usize;
        let ((r0, y0), (r1, y1)) = ((radius(m.pos[k * 128]), m.pos[k * 128][1] as f64), (radius(m.pos[(k + 1) * 128]), m.pos[(k + 1) * 128][1] as f64));
        r0 + (r1 - r0) * (y - y0) / (y1 - y0)
    };
    let (th, r) = polar_loop(&m.pos, &m.idx, 0.80, 128, [0.0, 0.008], false).unwrap();
    assert_eq!((th.len(), r.len()), (128, 128));
    assert!((th[32] - std::f64::consts::PI / 2.0).abs() < 1e-12);
    // pooled maximum over +-4 mm (the skirt narrows with height) then smoothing: close to the interpolated ring radius
    assert!(r.iter().all(|v| (v - r_at(0.80)).abs() < 2e-3), "{:?}", &r[..4]);
    // remove the triangles of 6 neighbouring columns: the empty bins are interpolated
    let kept: Vec<[u32; 3]> = m.idx.iter().copied().filter(|t| !t.iter().any(|&i| (40..46).contains(&(i as usize % 128)))).collect();
    let (_, rg) = polar_loop(&m.pos, &kept, 0.80, 128, [0.0, 0.008], false).unwrap();
    assert!((rg[42] - r[42]).abs() < 2e-3 && rg.iter().all(|v| v.is_finite()));
    // fewer than half of the bins covered: error
    let few: Vec<[u32; 3]> = m.idx.iter().copied().filter(|t| t.iter().all(|&i| (i as usize % 128) < 30)).collect();
    assert!(polar_loop(&m.pos, &few, 0.80, 128, [0.0, 0.008], false).is_err());
}
