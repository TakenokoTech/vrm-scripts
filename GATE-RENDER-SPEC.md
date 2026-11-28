# Rust port spec: gate_render (fixed-framing textured rendering)

Audience: the coding agent doing the implementation.
The source of truth for the semantics is the current Python implementation `tools/gate_render.py`
(and `skinning()` in `tools/body_sil_heat_nohair.py`, which provides its skinning).
This is not a spec for a general-purpose renderer. It is a spec for reimplementing the existing
"quick render for gate reports" as-is, only faster; the goal is that the output images match the
current ones. Lighting and MToon are not reproduced (the current implementation does not either).

## 1. Purpose and performance target

- From an input VRM, draw four PNGs (front, back, side, face zoom) with fixed framing.
- The current Python takes about 31 s per model for the full set. The target is **under 2 s for the
  full set**. (The cost is dominated by the per-triangle Python loop; a straightforward Rust port
  should be enough. Image-quality changes such as anti-aliasing are forbidden — the current images
  are the reference.)

## 2. Interface (CLI)

```
vrm-render <model.vrm> <out_prefix>
```

- Output: `<out_prefix>-front.png` / `-back.png` / `-side.png` / `-face.png`.
- Exit codes: 0 success / 1 argument or load error.

## 3. Loading and skinning

- GLB loading and accessor reading may be shared with vrm-pen (RUST-SPEC.md).
- Skinning is built only from the file's node transforms, **plus exactly one display-motivated arm
  pose** (the current convention, matching the viewer platform's display):
  - For a node named `J_Bip_L_UpperArm`, multiply its local matrix on the right by a Z rotation of
    **-1.43 rad**. For `J_Bip_R_UpperArm`, **+1.43 rad**.
  - It is applied after composing the local matrix and before composing the parent (`M = M_local @ Rz`).
  - No other pose corrections.
- Vertices are skinned by linear blending with the inverseBindMatrices of the skin of the mesh the
  prim belongs to (the stored 4 entries of JOINTS_0 / WEIGHTS_0 as-is).
  Prims without JOINTS_0, and prims of meshes without a skin, are not transformed.

## 4. Prims drawn and textures

- Only prims that **have TEXCOORD_0 and a baseColorTexture** are drawn.
  Prims without a texture are not drawn. baseColorFactor is not used.
- Textures are decoded to RGBA and held as floating point in 0..1.
- The color is the raw texture RGB (no lighting, no shading).

## 5. Framing (orthographic, all views)

The model's height range (ymin, ymax) is the min and max y of the skinned positions of the
index-used vertices of all prims. Canvas and scale:

- Full body (front / back / side): 640 x 1024 px.
  `scale = 0.94 * 1024 / (ymax - ymin)`,
  `py = 0.03 * 1024 + (ymax - y) * scale`.
  - front: `px = 320 - x * scale`, depth = z
  - back: `px = 320 + x * scale`, depth = -z
  - side: `px = 320 - z * scale`, depth = x
- Face: 1024 x 1024 px.
  - Iris vertices = the used vertices of prims whose material name contains `EyeIris`.
  - Eye center = the mean of all iris vertices. S = the distance between (the mean of iris vertices
    with x < 0) and (the mean of those with x > 0), as a 3D Euclidean distance. `scale = 160 / S`.
  - `px = 512 - (x - eye_center_x) * scale`, `py = 353 - (y - eye_center_y) * scale`,
    depth = z.

## 6. Rasterization rules

- Background color (0.93, 0.93, 0.94). The depth buffer is initialized to -infinity.
- Prims are drawn in the **order of the glTF `meshes` array** (and primitives within a mesh in order).
  Within a prim, triangles are drawn in **ascending average depth** (far to near), with a stable sort
  (ties keep the original triangle order).
- Coverage: take barycentric coordinates at the pixel center (+0.5); a pixel is inside if all three
  coordinates are **>= -0.001**. Triangles whose absolute area is below 1e-9 are discarded.
- Depth and UV are linearly interpolated with the barycentric coordinates (orthographic, so no
  perspective correction).
- Texture sampling: nearest. Take `u, v` modulo 1.0, then
  `tx = clamp(int((u%1) * tw), 0, tw-1)`, `ty = clamp(int((v%1) * th), 0, th-1)`.
  Rows are in image-file order (top first); v is not flipped (as in the current implementation).
- Pass 1 (all prims whose alphaMode is not BLEND):
  write color (raw RGB) and depth only for pixels where the texel alpha is **>= 0.5** and `z > depth`.
- Pass 2 (BLEND prims, after pass 1):
  for pixels where alpha is **> 0.01** and `z > depth - 0.004`, composite with
  `color = src*a + dst*(1-a)`. **Depth is not written**
  (fix of 2026-11-18: countermeasure for eyes behind a translucent fringe disappearing.
  Changing this rule changes the look of the face).
- Output: clamp to 0..1, multiply by 255, truncate the fraction to u8, save as PNG.

## 7. Acceptance criteria

Input: `vrm-viewer/models/raimu-face1-body1-fullskin.vrm`
Golden images: `costume-line/fixtures/gate-render/raimu-{front,back,side,face}.png`
(the output of the current Python implementation itself).

- For all 4 views, the comparison with the golden must satisfy:
  - IoU of non-background pixels >= 0.995
  - Fraction of pixels differing by more than 8/255 in any channel <= 0.5%
  (small differences at edge pixels are tolerated; pixel-exact match is not required)
- Performance: the full set (4 views) in under 2 seconds on this VM equivalent (1.5 shared cores).
- Note: the current implementation has known rendering artifacts (e.g. patches of wrong color on part
  of the skirt). They are out of scope here; anything not visible in the golden need not be reproduced.
  Conversely, do not make "improvements" that change the look of the golden (anti-aliasing, lighting,
  application of color factors).

### 7.5 Recorded result (reported by the maintainer)

Run on the real fixture: front / back / side are pixel-exact against the golden; face has a maximum
difference of 2 (0.000% of pixels differ by more than 8/255); IoU is 1.0000 for all views.
Performance on the real model: 1.08 s for the full set (shared 1.5 cores).
Resolved ambiguities: prim order is the `meshes` array order (the node-order implementation also
gave zero pixel difference on this fixture, but the meshes order is canonical); S is the 3D Euclidean
distance; the Python reference uses float64.

## 8. Implementation notes

- Parallelism: the 4 views are independent. Triangles within a prim depend on order because of depth
  sorting and depth testing, so first parallelize per view, and consider tile splitting (a triangle
  list per tile) only if needed.
- Image decoding/encoding: the `image` crate is assumed.
- When placed in the same repository as vrm-pen, share the GLB loading and skinning components
  (skinning differs only by the arm pose in §3, which can be absorbed by a pose-override mechanism).
