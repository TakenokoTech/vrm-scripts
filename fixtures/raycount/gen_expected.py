#!/usr/bin/env python3
"""Golden generator for the vrm-raycount fixtures.

Reproduces, value for value, what the costume line's Python analyzers
(posesettle_analyze.py and the settle inside-check) compute today.
The Rust tool is accepted when its output matches these files.
Run from ~/workspace/aituber (the tools/ imports resolve relative paths).
"""
import json
import sys
from collections import Counter

import numpy as np
from scipy.spatial import cKDTree

sys.path.insert(0, '/home/hatch/workspace/aituber/costume-line')
sys.path.insert(0, '/home/hatch/workspace/aituber/tools')
from penetration_fix import ray_inside          # noqa: E402
from body_sections import load_glb, acc_data    # noqa: E402

FIX = '/home/hatch/workspace/aituber/costume-line/fixtures/raycount'
CENTRE = (-0.416, -0.064)   # hips x/z of the kiss-squat pose family


def report(sp, btris, bverts, cx, cz):
    inside = ray_inside(sp, btris, np.array([1.0, 0, 0])) & \
        ray_inside(sp, btris, np.array([0, 0, 1.0]))
    dist, _ = cKDTree(bverts).query(sp)
    out = {
        'body_tris': int(len(btris)),
        'skirt_verts': int(len(sp)),
        'inside': int(inside.sum()),
        'clearance_min_mm': round(float(dist.min()) * 1000, 3),
        'clearance_p5_mm': round(float(np.percentile(dist, 5)) * 1000, 3),
    }
    ii = np.where(inside)[0]
    if len(ii):
        ring = np.arange(len(sp)) // 128
        ang = np.degrees(np.arctan2(sp[:, 0] - cx, sp[:, 2] - cz))
        rc = Counter((ring[ii] // 6 * 6).tolist())
        ac = Counter(np.clip((ang[ii] + 180) // 30 * 30 - 180, -180, 150).astype(int).tolist())
        out['front'] = int((np.abs(ang[ii]) < 60).sum())
        out['ring_bands'] = {str(k): int(v) for k, v in sorted(rc.items())}
        out['angle_bands'] = {str(k): int(v) for k, v in sorted(ac.items())}
        out['deepest'] = {
            'ring_min': int(ring[ii].min()), 'ring_max': int(ring[ii].max()),
            'y_min': round(float(sp[ii][:, 1].min()), 6),
            'y_max': round(float(sp[ii][:, 1].max()), 6),
        }
    else:
        out['front'] = 0
        out['ring_bands'] = {}
        out['angle_bands'] = {}
        out['deepest'] = None
    return out


def posed(tag):
    d = json.load(open(f'{FIX}/{tag}.json'))
    body = next(m for m in d['meshes'] if m['kind'] == 'body')
    skirt = next(m for m in d['meshes'] if m['kind'] == 'skirt')
    bp = np.array(body['pos'], dtype=np.float64)
    idx = np.array(body['idx'], dtype=np.int64).reshape(-1, 3)
    seen, keep = set(), []
    for t in idx:
        key = tuple(sorted(t.tolist()))
        if key not in seen:
            seen.add(key)
            keep.append(t)
    btris = bp[np.array(keep)]
    sp = np.array(skirt['pos'], dtype=np.float64)
    r = report(sp, btris, bp, *CENTRE)
    r['mode'] = 'posed'
    r['center'] = list(CENTRE)
    return r


def rest(tag):
    bt = json.load(open(f'{FIX}/body-tris.json'))
    bpos = np.array(bt['pos'], dtype=np.float64)
    bidx = np.array(bt['idx'], dtype=np.int64).reshape(-1, 3)
    btris = bpos[bidx]
    d = json.load(open(f'{FIX}/{tag}.json'))
    sp = np.array(d['meshes'][0]['pos'], dtype=np.float64)
    inside = ray_inside(sp, btris, np.array([1.0, 0, 0])) & \
        ray_inside(sp, btris, np.array([0, 0, 1.0]))
    dist, _ = cKDTree(bpos).query(sp)
    return {
        'mode': 'rest',
        'body_tris': int(len(btris)),
        'skirt_verts': int(len(sp)),
        'inside': int(inside.sum()),
        'clearance_min_mm': round(float(dist.min()) * 1000, 3),
        'clearance_p5_mm': round(float(np.percentile(dist, 5)) * 1000, 3),
    }


if __name__ == '__main__':
    # body triangles fixture (largest Body_00_SKIN prim of the base, bind pose)
    js, bc = load_glb('/home/hatch/workspace/aituber/vrm-viewer/models/raimu-face1-body1-fullskin.vrm')
    best = None
    for m in js['meshes']:
        for pr in m['primitives']:
            mat = js['materials'][pr['material']].get('name', '')
            if 'Body_00_SKIN' not in mat:
                continue
            idx = acc_data(js, bc, pr['indices']).ravel().astype(np.int64)
            if best is None or len(idx) > best[0]:
                pos = acc_data(js, bc, pr['attributes']['POSITION']).astype(np.float64)
                best = (len(idx), pos, idx)
    _, bpos, bidx = best
    json.dump({'pos': bpos.tolist(), 'idx': bidx.tolist()},
              open(f'{FIX}/body-tris.json', 'w'))
    print('body-tris.json:', len(bpos), 'verts,', len(bidx) // 3, 'tris')
    for tag in ('squatA-R3', 'playA-R3', 'squatA-S2', 'playA-S2'):
        r = posed(tag)
        json.dump(r, open(f'{FIX}/expected/{tag}.json', 'w'), indent=1)
        print(tag, '->', r['inside'], 'front', r['front'])
    for tag in ('settle-R3', 'settle-S2'):
        r = rest(tag)
        json.dump(r, open(f'{FIX}/expected/{tag}.json', 'w'), indent=1)
        print(tag, '->', r['inside'])
