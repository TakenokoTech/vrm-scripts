// Rasteriser replicating tools/model_shot.py render() semantics exactly
// (float64, same barycentric/depth/blend rules), fed by raster_dump.py.
// Usage: raster-rs <dump_dir>   -> writes <dump_dir>/frames.raw (RGB u8 per frame)
use std::{env, fs, path::Path, time::Instant};

struct Tex { w: usize, h: usize, data: Vec<u8> } // RGBA u8
struct Prim { blend: bool, tex: i32, tris: Vec<[f64;9]>, uv: Vec<[f64;6]> }

fn read_u32(b: &[u8], o: &mut usize) -> u32 { let v = u32::from_le_bytes(b[*o..*o+4].try_into().unwrap()); *o += 4; v }
fn read_i32(b: &[u8], o: &mut usize) -> i32 { let v = i32::from_le_bytes(b[*o..*o+4].try_into().unwrap()); *o += 4; v }
fn read_f64(b: &[u8], o: &mut usize) -> f64 { let v = f64::from_le_bytes(b[*o..*o+8].try_into().unwrap()); *o += 8; v }

fn load_tex(path: &Path) -> Vec<Tex> {
    let b = fs::read(path).unwrap(); let mut o = 0;
    let n = read_u32(&b, &mut o) as usize; let mut out = Vec::new();
    for _ in 0..n {
        let w = read_u32(&b, &mut o) as usize; let h = read_u32(&b, &mut o) as usize;
        let len = w*h*4; out.push(Tex{ w, h, data: b[o..o+len].to_vec() }); o += len;
    }
    out
}

fn load_frame(path: &Path) -> Vec<Prim> {
    let b = fs::read(path).unwrap(); let mut o = 0;
    let np = read_u32(&b, &mut o) as usize; let mut prims = Vec::new();
    for _ in 0..np {
        let blend = b[o] != 0; o += 1;
        let tex = read_i32(&b, &mut o);
        let nt = read_u32(&b, &mut o) as usize;
        let mut tris = Vec::with_capacity(nt); let mut uv = Vec::with_capacity(nt);
        for _ in 0..nt { let mut t = [0f64;9]; for k in 0..9 { t[k] = read_f64(&b, &mut o); } tris.push(t); }
        for _ in 0..nt { let mut t = [0f64;6]; for k in 0..6 { t[k] = read_f64(&b, &mut o); } uv.push(t); }
        prims.push(Prim{ blend, tex, tris, uv });
    }
    prims
}

fn render(prims: &[Prim], texs: &[Tex], wd: usize, h: usize,
          x0v: f64, x1v: f64, y0v: f64, y1v: f64, bg: [f64;3]) -> Vec<u8> {
    let mut img = vec![0f64; wd*h*3];
    for i in 0..wd*h { img[i*3] = bg[0]; img[i*3+1] = bg[1]; img[i*3+2] = bg[2]; }
    let mut depth = vec![-1e18f64; wd*h];
    for pass_blend in [false, true] {
        for p in prims {
            if p.blend != pass_blend || p.tex < 0 { continue; }
            let tex = &texs[p.tex as usize];
            let (tw, th) = (tex.w, tex.h);
            let n = p.tris.len();
            let mut px = vec![[0f64;3]; n]; let mut py = vec![[0f64;3]; n]; let mut zz = vec![[0f64;3]; n];
            for i in 0..n {
                for k in 0..3 {
                    px[i][k] = (p.tris[i][k*3] - x0v) / (x1v - x0v) * wd as f64;
                    py[i][k] = (y1v - p.tris[i][k*3+1]) / (y1v - y0v) * h as f64;
                    zz[i][k] = p.tris[i][k*3+2];
                }
            }
            let mut order: Vec<usize> = (0..n).collect();
            order.sort_by(|&a, &b| {
                let ma = (zz[a][0]+zz[a][1]+zz[a][2]) / 3.0;
                let mb = (zz[b][0]+zz[b][1]+zz[b][2]) / 3.0;
                ma.partial_cmp(&mb).unwrap_or(std::cmp::Ordering::Equal)
            });
            for &i in &order {
                let (ax, ay) = (px[i][0], py[i][0]);
                let (bx, by) = (px[i][1], py[i][1]);
                let (qx, qy) = (px[i][2], py[i][2]);
                let area = (bx-ax)*(qy-ay) - (by-ay)*(qx-ax);
                if area.abs() < 1e-9 { continue; }
                let xa = (px[i].iter().fold(f64::INFINITY, |a, &v| a.min(v)).floor() as i64).max(0);
                let xb = ((px[i].iter().fold(f64::NEG_INFINITY, |a, &v| a.max(v)).ceil() as i64).min(wd as i64 - 1)) + 1;
                let ya = (py[i].iter().fold(f64::INFINITY, |a, &v| a.min(v)).floor() as i64).max(0);
                let yb = ((py[i].iter().fold(f64::NEG_INFINITY, |a, &v| a.max(v)).ceil() as i64).min(h as i64 - 1)) + 1;
                if xb <= xa || yb <= ya { continue; }
                for yy in ya..yb {
                    let gy = yy as f64 + 0.5;
                    for xx in xa..xb {
                        let gx = xx as f64 + 0.5;
                        let w0 = ((bx-gx)*(qy-gy) - (by-gy)*(qx-gx)) / area;
                        let w1 = ((qx-gx)*(ay-gy) - (qy-gy)*(ax-gx)) / area;
                        let w2 = 1.0 - w0 - w1;
                        if w0 < -0.001 || w1 < -0.001 || w2 < -0.001 { continue; }
                        let z = w0*zz[i][0] + w1*zz[i][1] + w2*zz[i][2];
                        let di = (yy as usize)*wd + xx as usize;
                        if !pass_blend {
                            if z <= depth[di] { continue; }
                        } else {
                            if z <= depth[di] - 0.004 { continue; }
                        }
                        let u = w0*p.uv[i][0] + w1*p.uv[i][2] + w2*p.uv[i][4];
                        let v = w0*p.uv[i][1] + w1*p.uv[i][3] + w2*p.uv[i][5];
                        let uu = u - u.floor(); let vv = v - v.floor();
                        let tx = ((uu * tw as f64).clamp(0.0, (tw-1) as f64)) as usize;
                        let ty = ((vv * th as f64).clamp(0.0, (th-1) as f64)) as usize;
                        let to = (ty*tw + tx) * 4;
                        let sr = tex.data[to] as f64 / 255.0;
                        let sg = tex.data[to+1] as f64 / 255.0;
                        let sb = tex.data[to+2] as f64 / 255.0;
                        let sa = tex.data[to+3] as f64 / 255.0;
                        if !pass_blend {
                            if sa < 0.5 { continue; }
                            img[di*3] = sr; img[di*3+1] = sg; img[di*3+2] = sb;
                            depth[di] = z;
                        } else {
                            img[di*3]   = sr*sa + img[di*3]*(1.0-sa);
                            img[di*3+1] = sg*sa + img[di*3+1]*(1.0-sa);
                            img[di*3+2] = sb*sa + img[di*3+2]*(1.0-sa);
                            if z > depth[di] { depth[di] = z; }
                        }
                    }
                }
            }
        }
    }
    let mut out = vec![0u8; wd*h*3];
    for i in 0..wd*h*3 { out[i] = (img[i].clamp(0.0, 1.0) * 255.0) as u8; }
    out
}


fn main_stream() {
    let args: Vec<String> = env::args().collect();
    let texs = load_tex(Path::new(&args[2]));
    let meta_txt = fs::read_to_string(&args[3]).unwrap();
    let nums: Vec<f64> = meta_txt.lines().take(9).map(|l| l.trim().parse().unwrap()).collect();
    let (wd, h) = (nums[0] as usize, nums[1] as usize);
    let (x0v, x1v, y0v, y1v) = (nums[2], nums[3], nums[4], nums[5]);
    let bg = [nums[6], nums[7], nums[8]];
    use std::io::{self, Read as IoRead, Write as IoWrite};
    use std::sync::mpsc;
    let (job_tx, job_rx) = mpsc::channel::<(usize, Vec<Prim>)>();
    let (done_tx, done_rx) = mpsc::channel::<(usize, Vec<u8>)>();
    let job_rx = std::sync::Arc::new(std::sync::Mutex::new(job_rx));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let job_rx = job_rx.clone(); let done_tx = done_tx.clone();
        let texs_ref = &texs;
        handles.push(std::thread::scope(|_s| {}));
        drop(handles.pop());
        let _ = texs_ref;
        break;
    }
    // scoped threads need the scope API; use std::thread with leaked refs instead
    let texs_static: &'static [Tex] = unsafe { std::mem::transmute(&texs[..]) };
    let mut ths = Vec::new();
    for _ in 0..2 {
        let job_rx = job_rx.clone(); let done_tx = done_tx.clone();
        ths.push(std::thread::spawn(move || {
            loop {
                let job = { let lock = job_rx.lock().unwrap(); lock.recv() };
                match job {
                    Ok((idx, prims)) => {
                        let img = render(&prims, texs_static, wd, h, x0v, x1v, y0v, y1v, bg);
                        if done_tx.send((idx, img)).is_err() { break; }
                    }
                    Err(_) => break,
                }
            }
        }));
    }
    drop(done_tx);
    // reader thread: stdin -> jobs
    let reader = std::thread::spawn(move || {
        let mut stdin = io::stdin();
        let mut idx = 0usize;
        loop {
            let mut hdr = [0u8; 4];
            if stdin.read_exact(&mut hdr).is_err() { break; }
            let np = u32::from_le_bytes(hdr) as usize;
            let mut prims = Vec::new();
            let mut ok = true;
            for _ in 0..np {
                let mut b1 = [0u8; 1];
                if stdin.read_exact(&mut b1).is_err() { ok = false; break; }
                let mut b4 = [0u8; 4];
                if stdin.read_exact(&mut b4).is_err() { ok = false; break; }
                let tex = i32::from_le_bytes(b4);
                if stdin.read_exact(&mut b4).is_err() { ok = false; break; }
                let nt = u32::from_le_bytes(b4) as usize;
                let mut tris = Vec::with_capacity(nt); let mut uv = Vec::with_capacity(nt);
                let mut b8 = [0u8; 8];
                for _ in 0..nt { let mut t = [0f64; 9]; for k in 0..9 { if stdin.read_exact(&mut b8).is_err() { ok = false; break; } t[k] = f64::from_le_bytes(b8); } if !ok { break; } tris.push(t); }
                if !ok { break; }
                for _ in 0..nt { let mut t = [0f64; 6]; for k in 0..6 { if stdin.read_exact(&mut b8).is_err() { ok = false; break; } t[k] = f64::from_le_bytes(b8); } if !ok { break; } uv.push(t); }
                if !ok { break; }
                prims.push(Prim{ blend: b1[0] != 0, tex, tris, uv });
            }
            if !ok { break; }
            if job_tx.send((idx, prims)).is_err() { break; }
            idx += 1;
        }
        idx
    });
    let mut stdout = io::stdout();
    let mut next = 0usize;
    let mut pending: std::collections::BTreeMap<usize, Vec<u8>> = std::collections::BTreeMap::new();
    while let Ok((idx, img)) = done_rx.recv() {
        pending.insert(idx, img);
        while let Some(img) = pending.remove(&next) {
            stdout.write_all(&img).unwrap();
            next += 1;
        }
    }
    stdout.flush().unwrap();
    let _total = reader.join().unwrap();
    for t in ths { let _ = t.join(); }
}

mod stream2;

fn main() {
    if env::args().nth(1).map(|a| a == "stream").unwrap_or(false) {
        main_stream();
        return;
    }
    if env::args().nth(1).map(|a| a == "stream2").unwrap_or(false) {
        stream2::main_stream2();
        return;
    }
    let dir = env::args().nth(1).expect("dump_dir");
    let dirp = Path::new(&dir);
    let meta_txt = fs::read_to_string(dirp.join("meta.txt")).unwrap();
    let nums: Vec<f64> = meta_txt.lines().take(9).map(|l| l.trim().parse().unwrap()).collect();
    let (wd, h) = (nums[0] as usize, nums[1] as usize);
    let (x0v, x1v, y0v, y1v) = (nums[2], nums[3], nums[4], nums[5]);
    let bg = [nums[6], nums[7], nums[8]];
    let frames: Vec<String> = fs::read_to_string(dirp.join("frames.txt")).unwrap()
        .lines().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    let texs = load_tex(&dirp.join("textures.bin"));
    let mut raw = Vec::new();
    let t0 = Instant::now();
    for (k, f) in frames.iter().enumerate() {
        let prims = load_frame(&dirp.join(f));
        let img = render(&prims, &texs, wd, h, x0v, x1v, y0v, y1v, bg);
        raw.extend_from_slice(&img);
        println!("frame {}/{} t={:.1}s", k+1, frames.len(), t0.elapsed().as_secs_f64());
    }
    fs::write(dirp.join("frames.raw"), raw).unwrap();
    println!("done {:.1}s", t0.elapsed().as_secs_f64());
}
