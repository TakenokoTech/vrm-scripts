"""Reference `_slice_points` / `_polar_loop` as supplied by the maintainer (numpy 1.26 semantics).

Used to produce oracle loops for tests/skirt_golden.rs: see tools/polar_loop_oracle.py.
"""
import numpy as np

def _slice_points(pos, idx, y):
    P = pos[idx.reshape(-1, 3)]
    pts = []
    for t in P:
        for i in range(3):
            a, b = t[i], t[(i + 1) % 3]
            if (a[1] - y) * (b[1] - y) < 0:
                s = (y - a[1]) / (b[1] - a[1])
                pts.append(a + s * (b - a))
    if not pts:
        return np.zeros((0, 3))
    return np.array(pts)


def _polar_loop(pos, idx, y, n=128, centre=(0.0, 0.008)):
    c = np.array(centre)
    pooled = []
    for dy in (-0.004, -0.002, 0.0, 0.002, 0.004):
        pooled.append(_slice_points(pos, idx, y + dy))
    pts = np.concatenate([p for p in pooled if len(p)])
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
    assert known.sum() > n // 2, 'polar loop: too few covered bins'
    if not known.all():
        ext = np.concatenate([r, r, r])
        kn = ~np.isnan(ext)
        xi = np.arange(len(ext))
        ext[~kn] = np.interp(xi[~kn], xi[kn], ext[kn])
        r = ext[n:2 * n]
    k = np.array([1, 2, 3, 2, 1], dtype=float)
    k /= k.sum()
    rp = np.concatenate([r[-2:], r, r[:2]])
    r = np.convolve(rp, k, mode='same')[2:-2]
    thetas = np.linspace(0, 2 * np.pi, n, endpoint=False)
    return thetas, r
