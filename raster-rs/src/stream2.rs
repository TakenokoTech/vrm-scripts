// stream2: static geometry once (geometry.bin) + per-frame skin matrices on stdin.
// Skinning happens here; rasterisation is the unchanged `render()` of the parent module.
use super::*;
use std::io::{self, Read, Write};
use std::sync::{mpsc, Arc, Mutex};

struct Skin { mesh: usize, joints: Vec<u16>, weights: Vec<f64> }
struct GPrim { blend: bool, tex: i32, pos: Vec<f64>, uv: Vec<f64>, idx: Vec<u32>, skin: Option<Skin> }
struct Geo { prims: Vec<GPrim>, joint_counts: Vec<usize> }

struct Cur<'a> { b: &'a [u8], o: usize }
impl<'a> Cur<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.o.checked_add(n).filter(|&e| e <= self.b.len()).ok_or("geometry.bin: unexpected end")?;
        let s = &self.b[self.o..end]; self.o = end; Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> { Ok(self.take(1)?[0]) }
    fn u32(&mut self) -> Result<u32, String> { Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap())) }
    fn i32(&mut self) -> Result<i32, String> { Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap())) }
    fn f64s(&mut self, n: usize) -> Result<Vec<f64>, String> {
        let s = self.take(n.checked_mul(8).ok_or("size overflow")?)?;
        Ok(s.chunks_exact(8).map(|c| f64::from_le_bytes(c.try_into().unwrap())).collect())
    }
    fn u32s(&mut self, n: usize) -> Result<Vec<u32>, String> {
        let s = self.take(n.checked_mul(4).ok_or("size overflow")?)?;
        Ok(s.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect())
    }
    fn u16s(&mut self, n: usize) -> Result<Vec<u16>, String> {
        let s = self.take(n.checked_mul(2).ok_or("size overflow")?)?;
        Ok(s.chunks_exact(2).map(|c| u16::from_le_bytes(c.try_into().unwrap())).collect())
    }
}

fn load_geometry(path: &Path, texs: &[Tex]) -> Result<Geo, String> {
    let n_tex = texs.len();
    let b = fs::read(path).map_err(|e| format!("geometry.bin: {e}"))?;
    let mut c = Cur { b: &b, o: 0 };
    let np = c.u32()? as usize;
    let mut prims = Vec::new();
    for pi in 0..np {
        let blend = c.u8()? != 0;
        let tex = c.i32()?;
        if tex < -1 || (tex >= 0 && tex as usize >= n_tex) { return Err(format!("prim {pi}: bad tex_id {tex}")); }
        if tex >= 0 && (texs[tex as usize].w == 0 || texs[tex as usize].h == 0) { return Err(format!("prim {pi}: texture {tex} is empty")); }
        let n = c.u32()? as usize;
        let m = c.u32()? as usize;
        if m % 3 != 0 { return Err(format!("prim {pi}: index_count {m} not multiple of 3")); }
        let pos = c.f64s(n * 3)?;
        let uv = c.f64s(n * 2)?;
        let idx = c.u32s(m)?;
        if idx.iter().any(|&i| i as usize >= n) { return Err(format!("prim {pi}: index out of range")); }
        let skin = if c.u8()? != 0 {
            let mesh = c.u32()? as usize;
            let joints = c.u16s(n * 4)?;
            let weights = c.f64s(n * 4)?;
            Some(Skin { mesh, joints, weights })
        } else { None };
        prims.push(GPrim { blend, tex, pos, uv, idx, skin });
    }
    let nm = c.u32()? as usize;
    let mut joint_counts = Vec::new();
    for _ in 0..nm {
        let j = c.u32()? as usize;
        c.take(j * 4)?; // joint_nodes (Python-side only)
        c.take(j * 16 * 8)?; // ibm (already folded into skin_mats)
        joint_counts.push(j);
    }
    for (pi, p) in prims.iter().enumerate() {
        if let Some(s) = &p.skin {
            let j = *joint_counts.get(s.mesh).ok_or(format!("prim {pi}: bad mesh_id"))?;
            if s.joints.iter().any(|&x| x as usize >= j) { return Err(format!("prim {pi}: joint index >= joint_count")); }
        }
    }
    Ok(Geo { prims, joint_counts })
}

// anim_render.apply_skin: M_v = sum_k w[v,k] * mats[joints0[v,k]] (k = 0..3 in order, f64,
// no renormalisation); p' = (M_v * (p,1))[:3]. mats are column-major (element (i,k) at k*4+i).
fn skin_positions(pos: &[f64], s: &Skin, mats: &[f64]) -> Vec<f64> {
    let n = pos.len() / 3;
    let mut out = vec![0f64; n * 3];
    for v in 0..n {
        let mut m = [0f64; 16];
        for k in 0..4 {
            let w = s.weights[v * 4 + k];
            let src = &mats[s.joints[v * 4 + k] as usize * 16..][..16];
            for e in 0..16 { m[e] += w * src[e]; }
        }
        let (x, y, z) = (pos[v * 3], pos[v * 3 + 1], pos[v * 3 + 2]);
        // numpy einsum('vik,vk->vi') on a length-4 contraction sums as (t0+t2)+(t1+t3), no FMA
        // (verified bitwise on numpy 2.5.3 by tests/oracle.py; Vh[3] == 1.0 so t3 == m[12+i]).
        out[v * 3]     = (m[0] * x + m[8]  * z) + (m[4] * y + m[12]);
        out[v * 3 + 1] = (m[1] * x + m[9]  * z) + (m[5] * y + m[13]);
        out[v * 3 + 2] = (m[2] * x + m[10] * z) + (m[6] * y + m[14]);
    }
    out
}

fn build_prims(geo: &Geo, mats: &[Vec<f64>]) -> Vec<Prim> {
    geo.prims.iter().map(|p| {
        let skinned;
        let pos: &[f64] = match &p.skin {
            Some(s) => { skinned = skin_positions(&p.pos, s, &mats[s.mesh]); &skinned }
            None => &p.pos,
        };
        let nt = p.idx.len() / 3;
        let mut tris = Vec::with_capacity(nt);
        let mut uv = Vec::with_capacity(nt);
        for t in 0..nt {
            let mut a = [0f64; 9]; let mut b = [0f64; 6];
            for k in 0..3 {
                let v = p.idx[t * 3 + k] as usize;
                a[k * 3..k * 3 + 3].copy_from_slice(&pos[v * 3..v * 3 + 3]);
                b[k * 2..k * 2 + 2].copy_from_slice(&p.uv[v * 2..v * 2 + 2]);
            }
            tris.push(a); uv.push(b);
        }
        Prim { blend: p.blend, tex: p.tex, tris, uv }
    }).collect()
}

// returns bytes read; 0 = clean EOF, short = truncated
fn read_full(r: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() { let k = r.read(&mut buf[n..])?; if k == 0 { break; } n += k; }
    Ok(n)
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 5 { return Err("usage: raster-rs stream2 <textures.bin> <meta.txt> <geometry.bin>".into()); }
    let texs = Arc::new(load_tex(Path::new(&args[2])));
    let meta_txt = fs::read_to_string(&args[3]).map_err(|e| format!("meta.txt: {e}"))?;
    let nums: Vec<f64> = meta_txt.lines().take(9).map(|l| l.trim().parse::<f64>().map_err(|e| format!("meta.txt: {e}"))).collect::<Result<_, _>>()?;
    if nums.len() < 9 { return Err("meta.txt: need 9 lines".into()); }
    let (wd, h) = (nums[0] as usize, nums[1] as usize);
    let (x0v, x1v, y0v, y1v) = (nums[2], nums[3], nums[4], nums[5]);
    let bg = [nums[6], nums[7], nums[8]];
    let geo = Arc::new(load_geometry(Path::new(&args[4]), &texs)?);

    // A frame holds a permit from admission (reader) until its image is written to stdout, so
    // queued + rendering + reordering-pending frames total <= MAX_IN_FLIGHT even if frame k is slow.
    const MAX_IN_FLIGHT: usize = 6;
    let (permit_tx, permit_rx) = mpsc::channel::<()>();
    for _ in 0..MAX_IN_FLIGHT { permit_tx.send(()).unwrap(); }
    let (job_tx, job_rx) = mpsc::channel::<(usize, Vec<Vec<f64>>)>();
    let (done_tx, done_rx) = mpsc::channel::<(usize, Vec<u8>)>();
    let job_rx = Arc::new(Mutex::new(job_rx));
    let mut ths = Vec::new();
    for _ in 0..2 {
        let (job_rx, done_tx, texs, geo) = (job_rx.clone(), done_tx.clone(), texs.clone(), geo.clone());
        ths.push(std::thread::spawn(move || loop {
            let job = { job_rx.lock().unwrap().recv() };
            let Ok((idx, mats)) = job else { break };
            let prims = build_prims(&geo, &mats);
            let img = render(&prims, &texs, wd, h, x0v, x1v, y0v, y1v, bg);
            if done_tx.send((idx, img)).is_err() { break; }
        }));
    }
    drop(done_tx);
    drop(job_rx); // workers hold the only receivers, so a dead pool unblocks the reader

    let geo_r = geo.clone();
    let reader = std::thread::spawn(move || -> Result<usize, String> {
        let mut stdin = io::BufReader::with_capacity(1 << 16, io::stdin().lock());
        let mut idx = 0usize;
        loop {
            let mut hdr = [0u8; 4];
            match read_full(&mut stdin, &mut hdr).map_err(|e| e.to_string())? {
                0 => return Ok(idx),
                4 => {}
                _ => return Err(format!("frame {idx}: truncated header")),
            }
            if permit_rx.recv().is_err() { return Ok(idx); } // main loop is gone
            let nm = u32::from_le_bytes(hdr) as usize;
            if nm != geo_r.joint_counts.len() { return Err(format!("frame {idx}: mesh_count {nm} != {}", geo_r.joint_counts.len())); }
            let mut mats = Vec::with_capacity(nm);
            for &j in &geo_r.joint_counts {
                let mut buf = vec![0u8; j * 16 * 8];
                if read_full(&mut stdin, &mut buf).map_err(|e| e.to_string())? != buf.len() { return Err(format!("frame {idx}: truncated skin_mats")); }
                mats.push(buf.chunks_exact(8).map(|c| f64::from_le_bytes(c.try_into().unwrap())).collect());
            }
            if job_tx.send((idx, mats)).is_err() { return Ok(idx); }
            idx += 1;
        }
    });

    let mut stdout = io::stdout().lock();
    let mut next = 0usize;
    let mut pending = std::collections::BTreeMap::new();
    while let Ok((idx, img)) = done_rx.recv() {
        pending.insert(idx, img);
        while let Some(img) = pending.remove(&next) {
            stdout.write_all(&img).map_err(|e| e.to_string())?;
            next += 1;
            let _ = permit_tx.send(());
        }
    }
    stdout.flush().map_err(|e| e.to_string())?;
    drop(permit_tx); // release a reader still waiting for a permit (worker pool died)
    let sent = reader.join().map_err(|_| "reader panicked".to_string())?;
    let mut panicked = false;
    for t in ths { panicked |= t.join().is_err(); }
    let sent = sent?;
    if panicked { return Err("render worker panicked".into()); }
    if next != sent { return Err(format!("only {next} of {sent} frames were rendered")); }
    Ok(())
}

pub fn main_stream2() {
    let r = std::panic::catch_unwind(run).unwrap_or_else(|_| Err("panic".into()));
    if let Err(e) = r { eprintln!("raster-rs stream2: {e}"); std::process::exit(1); }
}
