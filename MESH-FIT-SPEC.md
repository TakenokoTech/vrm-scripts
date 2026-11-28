# Rust port spec: mesh_fit (real-mesh deformation + silhouette scoring loop)

Audience: the coding agent doing the implementation.
The source of truth for the semantics is the current Python implementation `tools/mesh_fit.py` and its
scoring parts `tools/sil_score3.py` (front, side) / `tools/sil_score2.py` (back).
The current implementation has constants hard-coded for Raimu's hair. This spec generalizes it into a
"batch candidate evaluation tool" by moving those constants into a config file.
The calculation rules themselves are unchanged from the current implementation.

## 1. Purpose and performance target

- The input is a cut-out real-mesh GLB (world coordinates, no skinning).
  Build many candidates by applying vertex operations to a specified hair prim, render each candidate
  flat in 3 views (front, side, back), and score it by IoU against the three-view silhouettes.
- The current Python takes about 3.3-3.7 s per candidate (including process start and loading).
  Searches run tens to hundreds of candidates, so this is the bottleneck.
- Target: **load once, evaluate 100 candidates in under 5 seconds** (marginal cost per candidate
  under 50 ms).

## 2. Interface (CLI)

```
vrm-meshfit <mesh.glb> --config <config.json> --candidates <candidates.json>
            [--out <scores.json>] [--render-dir <dir>]
```

- Without `--out`, write to stdout. With `--render-dir`, keep each candidate's 3 rendered PNGs at
  `<dir>/<candidate name>-<view>.png` (optional feature).
- Exit codes: 0 success / 1 argument or load error.

### candidates.json

```json
[{"name": "base"},
 {"name": "p-20m", "pitch": -20, "mirror": true},
 {"name": "p-20mw", "pitch": -20, "mirror": true, "widen": 1.1}]
```

Defaults for omitted fields: pitch 0, mirror false, widen 1.0, lengthen 1.0.

### Output (scores.json)

```json
[{"name": "base", "front": 0.602, "side": 0.724, "back": 0.654}]
```

Scores are rounded to 3 decimals, as in the current implementation.

### config.json (the currently embedded constants, externalized)

```json
{
  "hair_mesh_prefix": "Hair001",
  "tail_mask": "tail-mask.npy",
  "canvas": {"w": 900, "h": 496, "cx": 450.0, "cy": 248.0,
             "scale": 942.4, "centre_y": 1.40},
  "bg": [38, 40, 46], "fill": [240, 240, 240],
  "pivot": {"y": 1.60, "z": -0.06},
  "sheets": {"front": "sheet-front-head.png", "side": "sheet-side-head.png",
             "back": "sheet-back-head.png"},
  "eyes_front": {"model": [[410, 217], [489, 219]], "sheet": [[166, 179], [224, 176]]},
  "chin_front_sheet": 245,
  "eye_chin_side": {"model_eye": [498, 218], "model_chin": [492, 289],
                    "sheet_eye": [226, 189], "sheet_chin": [238, 246]},
  "frame_back": {"sheet": [47, 268], "model": [36, 314]}
}
```

The numbers above are for the acceptance fixture (Raimu). They change per character.

## 3. Loading and preprocessing (once)

- Read the GLB and keep POSITION and indices of all prims. Accessor reading may be shared with
  vrm-pen / vrm-render.
- The target prim is the first one whose mesh name starts with `hair_mesh_prefix`.
- Tail set: the vertices that are true in `tail_mask` (a boolean sequence with one entry per vertex;
  .npy format, or a text matrix of 0/1).
- Non-tail components: among the connected components of the target prim's vertices (connected by
  triangle edges), those whose tail-vertex fraction (mean) is **0.5 or less**. widen / lengthen apply
  only to these components.
  (Union-find over triangle edges (a,b) and (a,c) is equivalent to the current implementation.)

## 4. Vertex operations (per candidate, always applied to the original positions)

On a copy of the target prim's vertices, in the order pitch -> mirror -> widen/lengthen.

- **pitch** (degrees): rotate the tail vertices in the y-z plane around the pivot point (y=1.60,
  z=-0.06). With theta = pitch in radians, c = cos(theta), s = sin(theta):
  `y' = 1.60 + c*(y-1.60) - s*(z+0.06)`,
  `z' = -0.06 + s*(y-1.60) + c*(z+0.06)`.
- **mirror**: negate x of the tail vertices.
- **widen** (when f != 1): for each non-tail component, let rx be the x of the component's
  **lowest-index vertex**, and for all its vertices `x += rx * (f - 1)`.
- **lengthen** (when L != 1): only non-tail components satisfying one of the following are targets:
  the component's mean z < -0.015, or (mean |x| > 0.055 and component's max y < 1.56 and
  min y < 1.40). For a target component, let ytop = the component's max y; for each vertex
  `w = clamp((ytop - y) / 0.06, 0, 1)`, `y' = ytop - (ytop - y) * (1 + (L - 1) * w)`.
  widen and lengthen are applied in the same component loop, widen first (the means and ytop used by
  lengthen are taken from the positions after widen, as in the order of the current code).

## 5. Rendering (per candidate, 3 views)

- The canvas is w x h from the config, with background color bg. Draw all prims in GLB order, the target
  prim at its manipulated positions and the others at their original positions.
  All are flat fills of `fill` (no shading).
- Projection (scale = SC, centre_y = CYT):
  - front: `sx = cx + x*SC`, `sy = cy - (y - CYT)*SC`
  - back: `sx = cx - x*SC`, `sy = cy - (y - CYT)*SC`
  - side: `sx = cx + z*SC`, `sy = cy - (y - CYT)*SC`
- The triangle fill is PIL's `ImageDraw.polygon(fill=...)` with float64 coordinates as the reference passes
  them (reference: Pillow 10.2.0). Pillow truncates the vertices to integers and rasterizes with its own
  scanline rules (float32 edge intersections, corner handling), which the implementation reproduces exactly
  (a port of `ImagingDrawPolygon` / `polygon_generic`, verified against Pillow 10.2.0). Note that newer
  Pillow versions (e.g. 13.0.0) rasterize some triangles differently.

## 6. Scoring (semantics of the current sil_score3 / sil_score2)

Masking is common to the 3 views:
- Sheet side: pixels of the sheet image whose RGB sum is **below 700**.
- Model side: pixels of the rendered image whose sum over channels of |pixel - bg| is **above 45**.
- Both are processed as "largest 4-connected component" -> "hole filling (background not reachable
  from the border becomes foreground)", in this order.

- **front**: map the model mask into sheet coordinates with the similarity transform (rotation +
  uniform scale + translation) taking the 2 model eye points to the 2 sheet eye points (inverse
  mapping, nearest sampling with `np.round`, i.e. round-half-to-even), and compute IoU within the
  half-open band of rows [30, int(chin_front_sheet * 1.30)).
- **side**: no rotation. Scale = (sheet chin y - sheet eye y) / (model chin y - model eye y),
  translated so the eyes coincide (nearest sampling with `np.round`, round-half-to-even). The band is the
  half-open rows [0, int(sheet chin y * 1.28)). IoU within it. If the union is empty the score is 0.
- **back**: there are no eyes, so use fixed frames. Cut both the sheet and the model mask with the frame
  (top, anchor): H = anchor - top, rows top to int(anchor + 0.25*H), columns trimmed to the extent of
  the mask. Resize the cut-out (as a 0/255 image, PIL `resize(..., Image.NEAREST)`, then `> 127`) to
  height 420 (width int(w * 420 / h), minimum 1),
  place it on a 460 x 460 canvas at top 10, horizontally centered, and compute IoU.
  The frames are `frame_back` sheet / model in the config.

## 7. Acceptance criteria

Fixtures (outside this repository, inside the AITuber workspace):
- Input GLB: `raimu-work/raimu-hairmesh.glb`
- Tail mask: `raimu-work/3view/tail-mask.npy`
- Sheet images: `raimu-work/sheet-{front,side,back}-head.png`
- Config: the numbers in the config example of §2.

Golden (output of the current Python implementation):

| Candidate | front | side | back |
|---|---|---|---|
| (no operation) | 0.602 | 0.724 | 0.654 |
| pitch -20, mirror | 0.564 | 0.738 | 0.702 |
| pitch -20, mirror, widen 1.1 | 0.562 | 0.738 | 0.700 |
| pitch -40, mirror, widen 1.2, lengthen 1.2 | 0.573 | 0.639 | 0.697 |

- For all candidates and all views, the difference from the golden must be **within +-0.005**.
  (The difference in edge-pixel rules is expected to be absorbed within this range. If it is far off,
  the fill rule or the interpretation of masking is wrong.)
- Performance: 100 candidates evaluated in one batch on the above fixture in under 5 seconds on this VM
  equivalent (1.5 shared cores).

## 8. Out of scope and implementation notes

- Out of scope: editing .vroid hair strands, skinning, three-vrm rendering, manipulating prims other than
  hair. This tool is dedicated to "searching real-mesh candidates"; the step that reflects a winning
  candidate back into the real file is separate.
- Implementation notes: per candidate, only the target prim's vertices and their rendering and scoring
  change. The sheet-side masks and the connected components are common to all candidates, so compute them
  once beforehand. Parallelizing over candidates with rayon should work straightforwardly.
- When placed in the same repository as vrm-pen / vrm-render, share the GLB loading.
