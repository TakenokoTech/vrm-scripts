#!/usr/bin/env python3
"""Bitwise oracle: stream2 (Rust skinning) vs stream (triangles skinned by anim_render.apply_skin).
Usage: python3 -I tests/oracle.py <path/to/raster-rs>   (needs numpy)"""
import sys, struct, subprocess, tempfile, os
import numpy as np

def apply_skin(V, J, Wt, mats):  # verbatim from motion-line/src/anim_render.py
    M = np.einsum('vj,vjik->vik', Wt, mats[J])
    Vh = np.concatenate([V, np.ones((len(V),1), np.float32)], axis=1)
    return np.einsum('vik,vk->vi', M, Vh)[:, :3]

exe = sys.argv[1]
rng = np.random.default_rng(7)
WD, H = 96, 160
tex = [(rng.random((16, 16, 4)) * 255).astype(np.uint8) for _ in range(3)]
for t in tex: t[..., 3] = np.where(rng.random((16, 16)) < 0.8, 255, 0)
tex[2][..., 3] = rng.integers(40, 255, (16, 16))

def mk_prim(n, nt, skinned, mesh, J, blend, tid):
    P = (rng.random((n, 3)) - 0.5) * 1.2
    I = rng.integers(0, n, (nt, 3))
    pr = dict(P=P, I=I, uv=rng.random((n, 2)) * 1.4, blend=blend, tex=tid, mesh=mesh, J=None, W=None)
    if skinned:
        pr['J'] = rng.integers(0, J, (n, 4)).astype(np.uint16)
        w = rng.random((n, 4)); w[:, 3] *= rng.integers(0, 2, n); w /= w.sum(1, keepdims=True)
        pr['W'] = w.astype(np.float32).astype(np.float64)   # f32 -> f64, not renormalised
    return pr
JC = [7, 5]
prims = [mk_prim(300, 400, True, 0, 7, 0, 0), mk_prim(200, 300, False, 0, 0, 0, 1),
         mk_prim(250, 350, True, 1, 5, 1, 2), mk_prim(150, 200, True, 0, 7, 1, 2),
         mk_prim(50, 60, True, 1, 5, 0, -1)]

def frame_mats():
    out = []
    for J in JC:
        m = np.tile(np.eye(4), (J, 1, 1))
        m[:, :3, :3] += rng.normal(size=(J, 3, 3)) * 0.25
        m[:, :3, 3] = rng.normal(size=(J, 3)) * 0.1
        out.append(m)
    return out
frames = [frame_mats() for _ in range(int(os.environ.get('FRAMES', 5)))]

d = tempfile.mkdtemp()
with open(f'{d}/textures.bin', 'wb') as f:
    f.write(struct.pack('<I', len(tex)))
    for t in tex: f.write(struct.pack('<II', 16, 16) + t.tobytes())
open(f'{d}/meta.txt', 'w').write('\n'.join(map(str, [WD, H, -0.7, 0.7, -0.9, 0.9, 0.9, 0.9, 0.9])) + '\n')
with open(f'{d}/geometry.bin', 'wb') as f:
    f.write(struct.pack('<I', len(prims)))
    for p in prims:
        n = len(p['P'])
        f.write(struct.pack('<BiII', p['blend'], p['tex'], n, p['I'].size))
        f.write(p['P'].astype('<f8').tobytes() + p['uv'].astype('<f8').tobytes() + p['I'].astype('<u4').tobytes())
        if p['J'] is None: f.write(b'\0')
        else: f.write(struct.pack('<BI', 1, p['mesh']) + p['J'].astype('<u2').tobytes() + p['W'].astype('<f8').tobytes())
    f.write(struct.pack('<I', len(JC)))
    for J in JC: f.write(struct.pack('<I', J) + np.arange(J, dtype='<u4').tobytes() + np.zeros(J * 16, '<f8').tobytes())

s2 = bytearray(); s1 = bytearray()
for fr in frames:
    s2 += struct.pack('<I', len(JC))
    for m in fr: s2 += m.transpose(0, 2, 1).astype('<f8').tobytes()   # column-major
    s1 += struct.pack('<I', len(prims))
    for p in prims:
        V = apply_skin(p['P'], p['J'], p['W'], frames and fr[p['mesh']]) if p['J'] is not None else p['P']
        tris = V[p['I']]; uv = p['uv'][p['I']]
        s1 += struct.pack('<BiI', p['blend'], p['tex'], len(tris)) + tris.astype('<f8').tobytes() + uv.astype('<f8').tobytes()

def run(args, data):
    r = subprocess.run([exe] + args, input=bytes(data), capture_output=True)
    assert r.returncode == 0, r.stderr.decode()
    return r.stdout
a = run(['stream', f'{d}/textures.bin', f'{d}/meta.txt'], s1)
b = run(['stream2', f'{d}/textures.bin', f'{d}/meta.txt', f'{d}/geometry.bin'], s2)
nz = int(np.count_nonzero(np.frombuffer(a, np.uint8) != int(0.9 * 255)))
assert len(a) == len(frames) * WD * H * 3 and nz > 1000, (len(a), nz)
diff = np.count_nonzero(np.frombuffer(a, np.uint8) != np.frombuffer(b, np.uint8)) if len(a) == len(b) else -1
print(f'frames={len(frames)} bytes={len(a)} drawn={nz} differing={diff}')
sys.exit(0 if a == b else 1)
