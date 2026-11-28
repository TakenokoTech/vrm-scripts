"""Write oracle polar loops (reference implementation, numpy 1.26) for tests/skirt_golden.rs.

    python tools/polar_loop_oracle.py skirt-pos-ease10.npy <sy> <out_dir>

Outputs <out_dir>/polar-oracle.json with the loops at y = 0.918 / 0.940 / 0.962 on the raw skirt ("raw") and on
the skirt with y / sy ("scaled", the path the belt takes for a character whose hips scale is sy).
"""
import json
import sys

import numpy as np

sys.path.insert(0, __file__.rsplit("/", 1)[0])
from ref_polar_loop import _polar_loop, _slice_points  # noqa: E402


def _polar_loop_f64(pos, idx, y, n=128, centre=(0.0, 0.008)):
    """Same as the reference, but angles/radii/bins in float64 (the crossings stay float32)."""
    c = np.array(centre)
    pts = np.concatenate([p for p in (_slice_points(pos, idx, y + d) for d in (-0.004, -0.002, 0.0, 0.002, 0.004)) if len(p)]).astype(np.float64)
    th = np.arctan2(pts[:, 0] - c[0], pts[:, 2] - c[1]) % (2 * np.pi)
    rr = np.hypot(pts[:, 0] - c[0], pts[:, 2] - c[1])
    bins = (th / (2 * np.pi) * n).astype(int) % n
    r = np.full(n, np.nan)
    for b in range(n):
        sel = rr[bins == b]
        sel = sel[sel < 0.165]
        if len(sel):
            r[b] = sel.max()
    known = ~np.isnan(r)
    if not known.all():
        ext = np.concatenate([r, r, r])
        kn = ~np.isnan(ext)
        xi = np.arange(len(ext))
        ext[~kn] = np.interp(xi[~kn], xi[kn], ext[kn])
        r = ext[n:2 * n]
    k = np.array([1, 2, 3, 2, 1], dtype=float)
    k /= k.sum()
    rp = np.concatenate([r[-2:], r, r[:2]])
    return np.convolve(rp, k, mode='same')[2:-2]

pos_path, sy, out = sys.argv[1], float(sys.argv[2]), sys.argv[3]
pos = np.load(pos_path)
n, rings = 128, pos.shape[0] // 128
idx = []
for k in range(rings - 1):
    for i in range(n):
        a, b = k * n + i, k * n + (i + 1) % n
        idx += [a, a + n, b, b, a + n, b + n]
idx = np.array(idx, dtype=np.uint32)
scaled = pos.copy()
scaled[:, 1] = scaled[:, 1] / sy
res = {"raw": {}, "scaled": {}, "raw64": {}, "scaled64": {}}
for y in (0.918, 0.940, 0.962):
    res["raw"][str(y)] = _polar_loop(pos, idx, y)[1].tolist()
    res["scaled"][str(y)] = _polar_loop(scaled, idx, y)[1].tolist()
    res["raw64"][str(y)] = _polar_loop_f64(pos, idx, y).tolist()
    res["scaled64"][str(y)] = _polar_loop_f64(scaled, idx, y).tolist()
json.dump(res, open(f"{out}/polar-oracle.json", "w"))
