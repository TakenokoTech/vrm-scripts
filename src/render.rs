//! Fixed-framing textured orthographic renderer (see GATE-RENDER spec).
use crate::glb::{Glb, SkinnedPrim};
use crate::math::*;
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;

const BG: [f64; 3] = [0.93, 0.93, 0.94];
const ARM_RAD: f64 = 1.43;

pub struct Tex {
    w: usize,
    h: usize,
    rgba: Vec<u8>,
}

pub struct RPrim {
    pos: Vec<V3>,
    uv: Vec<[f64; 2]>,
    tris: Vec<[usize; 3]>,
    tex: Arc<Tex>,
    blend: bool,
}

pub struct Model {
    prims: Vec<RPrim>,
    pub ymin: f64,
    pub ymax: f64,
    iris: Vec<V3>,
}

fn rz(a: f64) -> Mat4 {
    let (s, c) = a.sin_cos();
    let mut m = ident();
    m[0][0] = c;
    m[0][1] = -s;
    m[1][0] = s;
    m[1][1] = c;
    m
}

fn texture_image(g: &Glb, mat: usize) -> Option<usize> {
    let t = g.json["materials"][mat]["pbrMetallicRoughness"]["baseColorTexture"]["index"].as_u64()?;
    g.json["textures"][t as usize]["source"].as_u64().map(|v| v as usize)
}

fn decode(g: &Glb, img: usize) -> Result<Tex, String> {
    let v = g.json["images"][img]["bufferView"].as_u64().ok_or(format!("image {img}: only bufferView images are supported"))?;
    let bv = &g.json["bufferViews"][v as usize];
    let (o, l) = (bv["byteOffset"].as_u64().unwrap_or(0) as usize, bv["byteLength"].as_u64().ok_or("bufferView.byteLength")? as usize);
    let bytes = g.bin.get(o..o + l).ok_or("image bufferView exceeds BIN")?;
    let im = image::load_from_memory(bytes).map_err(|e| format!("image {img}: {e}"))?.to_rgba8();
    Ok(Tex { w: im.width() as usize, h: im.height() as usize, rgba: im.into_raw() })
}

pub fn load(g: &Glb) -> Result<Model, String> {
    let scene = g.scene();
    let mut post = vec![];
    for (name, a) in [("J_Bip_L_UpperArm", -ARM_RAD), ("J_Bip_R_UpperArm", ARM_RAD)] {
        for (i, n) in scene.names.iter().enumerate() {
            if n == name {
                post.push((i, rz(a)));
            }
        }
    }
    let world = scene.world_ex(&[], &post);

    struct Pending {
        pos: Vec<V3>,
        uv: Vec<[f64; 2]>,
        tris: Vec<[usize; 3]>,
        img: usize,
        blend: bool,
    }
    let (mut pend, mut iris) = (vec![], vec![]);
    let (mut ymin, mut ymax) = (f64::INFINITY, f64::NEG_INFINITY);
    // Draw order is the meshes-array order (canonical per spec); stable, so nodes sharing a mesh keep node order.
    let mut prims = g.all_prims();
    prims.sort_by_key(|r| (r.mesh, r.prim));
    for r in prims {
        let sp = SkinnedPrim::load(g, &r)?;
        let pos = sp.skin_or_raw(&world);
        let mut used = vec![false; pos.len()];
        for t in &sp.tris {
            for &i in t {
                used[i] = true;
            }
        }
        for (p, _) in pos.iter().zip(&used).filter(|(_, &u)| u) {
            ymin = ymin.min(p[1]);
            ymax = ymax.max(p[1]);
        }
        if r.material.contains("EyeIris") {
            iris.extend(pos.iter().zip(&used).filter(|(_, &u)| u).map(|(p, _)| *p));
        }
        let (Some(ta), Some(mi)) = (g.attr(&r, "TEXCOORD_0"), r.material_idx) else { continue };
        let Some(img) = texture_image(g, mi) else { continue };
        let (uvf, _) = g.read_f64(ta)?;
        let uv: Vec<[f64; 2]> = uvf.chunks(2).map(|c| [c[0], c[1]]).collect();
        if uv.len() != pos.len() {
            return Err("TEXCOORD_0 count differs from POSITION".into());
        }
        let blend = g.json["materials"][mi]["alphaMode"].as_str() == Some("BLEND");
        pend.push(Pending { pos, uv, tris: sp.tris, img, blend });
    }
    if !ymin.is_finite() || ymax <= ymin {
        return Err("model has no usable vertices".into());
    }
    let mut ids: Vec<usize> = pend.iter().map(|p| p.img).collect();
    ids.sort();
    ids.dedup();
    let texs: HashMap<usize, Arc<Tex>> = ids.par_iter().map(|&i| decode(g, i).map(|t| (i, Arc::new(t)))).collect::<Result<_, _>>()?;
    let prims = pend.into_iter().map(|p| RPrim { pos: p.pos, uv: p.uv, tris: p.tris, tex: texs[&p.img].clone(), blend: p.blend }).collect();
    Ok(Model { prims, ymin, ymax, iris })
}

/// px = ox + kx * (v[ia] - ca); py = oy + ky * (v[1] - cb); depth = kd * v[id]
struct Cam {
    name: &'static str,
    w: usize,
    h: usize,
    ia: usize,
    kx: f64,
    ox: f64,
    ca: f64,
    ky: f64,
    oy: f64,
    cb: f64,
    id: usize,
    kd: f64,
}

impl Cam {
    fn project(&self, v: V3) -> [f64; 3] {
        [self.ox + self.kx * (v[self.ia] - self.ca), self.oy + self.ky * (v[1] - self.cb), self.kd * v[self.id]]
    }
}

fn cams(m: &Model) -> Result<Vec<Cam>, String> {
    let s = 0.94 * 1024.0 / (m.ymax - m.ymin);
    let (oy, cb) = (0.03 * 1024.0, m.ymax);
    let body = |name, ia, kx, id, kd| Cam { name, w: 640, h: 1024, ia, kx, ox: 320.0, ca: 0.0, ky: -s, oy, cb, id, kd };
    let mut v = vec![body("front", 0, -s, 2, 1.0), body("back", 0, s, 2, -1.0), body("side", 2, -s, 0, 1.0)];

    let mean = |pts: Vec<&V3>| -> Option<V3> {
        if pts.is_empty() {
            return None;
        }
        let n = pts.len() as f64;
        Some([0, 1, 2].map(|a| pts.iter().map(|p| p[a]).sum::<f64>() / n))
    };
    let all = mean(m.iris.iter().collect()).ok_or("no EyeIris vertices (needed for the face view)")?;
    let l = mean(m.iris.iter().filter(|p| p[0] < 0.0).collect()).ok_or("no EyeIris vertices with x < 0")?;
    let r = mean(m.iris.iter().filter(|p| p[0] > 0.0).collect()).ok_or("no EyeIris vertices with x > 0")?;
    let sep = ((l[0] - r[0]).powi(2) + (l[1] - r[1]).powi(2) + (l[2] - r[2]).powi(2)).sqrt();
    if sep <= 0.0 {
        return Err("degenerate iris separation".into());
    }
    let fs = 160.0 / sep;
    v.push(Cam { name: "face", w: 1024, h: 1024, ia: 0, kx: -fs, ox: 512.0, ca: all[0], ky: -fs, oy: 353.0, cb: all[1], id: 2, kd: 1.0 });
    Ok(v)
}

fn sample(t: &Tex, u: f64, v: f64) -> [f64; 4] {
    let tx = ((u.rem_euclid(1.0) * t.w as f64) as i64).clamp(0, t.w as i64 - 1) as usize;
    let ty = ((v.rem_euclid(1.0) * t.h as f64) as i64).clamp(0, t.h as i64 - 1) as usize;
    let p = &t.rgba[(ty * t.w + tx) * 4..][..4];
    [p[0] as f64 / 255.0, p[1] as f64 / 255.0, p[2] as f64 / 255.0, p[3] as f64 / 255.0]
}

struct Frame {
    w: usize,
    h: usize,
    color: Vec<[f64; 3]>,
    depth: Vec<f64>,
}

fn draw(f: &mut Frame, cam: &Cam, p: &RPrim) {
    let pv: Vec<[f64; 3]> = p.pos.iter().map(|&v| cam.project(v)).collect();
    let key: Vec<f64> = p.tris.iter().map(|t| (pv[t[0]][2] + pv[t[1]][2] + pv[t[2]][2]) / 3.0).collect();
    let mut order: Vec<usize> = (0..p.tris.len()).collect();
    order.sort_by(|&a, &b| key[a].total_cmp(&key[b])); // stable: far to near
    for ti in order {
        let t = p.tris[ti];
        let (a, b, c) = (pv[t[0]], pv[t[1]], pv[t[2]]);
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if !(area.abs() >= 1e-9) || ![a, b, c].iter().all(|v| v.iter().all(|x| x.is_finite())) {
            continue;
        }
        let inv = 1.0 / area;
        let lo = |i: usize| a[i].min(b[i]).min(c[i]);
        let hi = |i: usize| a[i].max(b[i]).max(c[i]);
        let x0 = ((lo(0) - 0.5).floor() as i64 - 1).max(0);
        let x1 = ((hi(0) - 0.5).ceil() as i64 + 1).min(f.w as i64 - 1);
        let y0 = ((lo(1) - 0.5).floor() as i64 - 1).max(0);
        let y1 = ((hi(1) - 0.5).ceil() as i64 + 1).min(f.h as i64 - 1);
        let (ua, ub, uc) = (p.uv[t[0]], p.uv[t[1]], p.uv[t[2]]);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                let w0 = ((b[0] - px) * (c[1] - py) - (b[1] - py) * (c[0] - px)) * inv;
                let w1 = ((c[0] - px) * (a[1] - py) - (c[1] - py) * (a[0] - px)) * inv;
                let w2 = 1.0 - w0 - w1;
                if w0 < -0.001 || w1 < -0.001 || w2 < -0.001 {
                    continue;
                }
                let z = w0 * a[2] + w1 * b[2] + w2 * c[2];
                let i = y as usize * f.w + x as usize;
                let need = if p.blend { f.depth[i] - 0.004 } else { f.depth[i] };
                if !(z > need) {
                    continue;
                }
                let tex = sample(&p.tex, w0 * ua[0] + w1 * ub[0] + w2 * uc[0], w0 * ua[1] + w1 * ub[1] + w2 * uc[1]);
                if p.blend {
                    let al = tex[3];
                    if al > 0.01 {
                        for k in 0..3 {
                            f.color[i][k] = tex[k] * al + f.color[i][k] * (1.0 - al);
                        }
                    }
                } else if tex[3] >= 0.5 {
                    f.color[i] = [tex[0], tex[1], tex[2]];
                    f.depth[i] = z;
                }
            }
        }
    }
}

pub fn render_all(m: &Model) -> Result<Vec<(&'static str, image::RgbImage)>, String> {
    cams(m)?
        .par_iter()
        .map(|cam| {
            let mut f = Frame { w: cam.w, h: cam.h, color: vec![BG; cam.w * cam.h], depth: vec![f64::NEG_INFINITY; cam.w * cam.h] };
            for blend in [false, true] {
                for p in m.prims.iter().filter(|p| p.blend == blend) {
                    draw(&mut f, cam, p);
                }
            }
            let raw: Vec<u8> = f.color.iter().flat_map(|c| c.map(|v| (v.clamp(0.0, 1.0) * 255.0) as u8)).collect();
            let img = image::RgbImage::from_raw(cam.w as u32, cam.h as u32, raw).ok_or("image buffer size")?;
            Ok((cam.name, img))
        })
        .collect()
}
