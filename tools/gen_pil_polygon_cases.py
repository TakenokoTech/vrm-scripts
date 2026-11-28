"""Generate tests/fixtures/pil_polygon.json: triangles rasterized by Pillow's ImageDraw.polygon.

Run with Pillow 10.2.0 (the version used by the reference implementation); newer Pillow versions
rasterize some triangles differently.

    python tools/gen_pil_polygon_cases.py tests/fixtures/pil_polygon.json
"""
import json
import random
import sys

from PIL import Image, ImageDraw

W = H = 24
random.seed(1)
cases = []
for k in range(160):
    kind = k % 4
    if kind == 0:  # large, partly outside the canvas
        pts = [(random.uniform(-6, W + 6), random.uniform(-6, H + 6)) for _ in range(3)]
    elif kind == 1:  # small cells, like hair-mesh triangles
        cx, cy = random.uniform(0, W), random.uniform(0, H)
        pts = [(cx + random.uniform(-3, 3), cy + random.uniform(-3, 3)) for _ in range(3)]
    elif kind == 2:  # knife-edge coordinates
        pts = [(random.randint(0, W) + random.choice([-1e-7, 0, 1e-7, 0.5, 0.4999999]),
                random.randint(0, H) + random.choice([-1e-7, 0, 1e-7, 0.5, 0.4999999])) for _ in range(3)]
    else:  # integer vertices (includes degenerate and horizontal edges)
        pts = [(random.randint(0, W - 1), random.randint(0, H - 1)) for _ in range(3)]
    im = Image.new("RGB", (W, H), (38, 40, 46))
    ImageDraw.Draw(im).polygon([tuple(p) for p in pts], fill=(240, 240, 240))
    mask = "".join("1" if im.getpixel((x, y))[0] == 240 else "0" for y in range(H) for x in range(W))
    cases.append({"tri": pts, "mask": mask})
json.dump({"w": W, "h": H, "pillow": "10.2.0", "cases": cases}, open(sys.argv[1], "w"), separators=(",", ":"))
