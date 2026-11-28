# vrm-skirtgen spec (Rust port of the skirt generator)

Status: for the implementer (vrm-scripts repository).
The current source of truth is the Python implementation `costume-line/p2_skirt_on_base.py` (generation) and
`costume-line/vrm_attach.py` (attachment). Background knowledge: `costume-line/SKIRT-FLUTTER-KNOWLEDGE.md`.

## 0. Purpose and scope

- To do: from the skin mesh of a fullskin base VRM, generate the skirt (plus belt and buckle) shapes,
  draw the textures, and output an attachment spec JSON and the geometry (npz equivalent). Generation is the
  bottleneck of candidate search (currently about 4-10 s each), so this is what gets sped up.
- Not to do: attaching to the GLB itself (the existing assembler's input format is the output contract;
  attachment stays as it is). Spring/weight assignment (a separate step).
- Pixel match of textures is not required (§6). Exact match is required for the shape.

## 1. CLI

```
vrm-skirtgen <base.vrm> --config <config.json> --out-dir <dir>
```

Outputs (inside out-dir):
- A geometry set equivalent to `geom.npz` (the format may be proposed by the implementation, but the §7
  verification must be possible: pos/nrm/uv/idx of skirt/belt/buckle)
- `skirt-tex.png` / `belt-tex.png` / `buckle-tex.png`
- `spec.json` (format of §5; the current assembler must be able to read it as-is)

## 2. config (all character- and garment-specific values go here)

```json
{
  "skin_material_substr": "Body_00_SKIN",
  "template_material": "N00_007_01_Tops_01_CLOTH",
  "hide_prims": ["N00_007_01_Tops_01_CLOTH", "N00_002_03_Tops_01_CLOTH"],
  "top": 1.030, "hem": 0.518, "ring_step": 0.012, "segments": 128,
  "centre": [0.0, 0.008],
  "ease_profile": [[0.518, 0.060], [0.60, 0.038], [0.70, 0.022],
                   [0.80, 0.012], [0.88, 0.009], [0.92, 0.010],
                   [0.97, 0.010], [1.03, 0.011]],
  "ease_scale": 1.0,
  "front_ease": 0.0,
  "wave": [[3, 0.0042], [5, 0.0026], [8, 0.0014]],
  "wave_fade_top": 0.593,
  "hips_ref": 0.841
}
```

- Units are meters. Angles are radians.
- Anchor heights (top / hem / the y of ease_profile / wave_fade_top) are scaled automatically by the ratio
  of the y of the base's `J_Bip_C_Hips` node to `hips_ref` (Raimu is the reference 1.000, Umi 0.876).
  The ease amounts themselves are not scaled.

## 3. Taking the body contour (body_loop)

For each height y, take the polar contour r(theta) (theta divided into `segments` equal parts) from the
triangles of the skin prim (the prim whose material name contains `skin_material_substr`):

1. Keep the triangles whose vertex y range overlaps [y-0.008, y+0.008].
2. Sample each triangle's face with a 7x7 barycentric grid ((i/6, j/6), i+j<=6, 28 points) and keep only the
   points with |sample_y - y| < 0.008.
3. Bin by angle theta = atan2(x-cx, z-cz) (normalized to [0, 2pi)) from the center (cx, cz) and by radius;
   from only the samples with radius < 0.165, take the maximum per bin (the outer side of the surface).
4. Bins below 0.55x the median are treated as missing. Missing bins are filled by linear interpolation along
   the circumference (closing the gap between the legs). It is an error if the covered bins are
   segments/4 or fewer.
5. Smoothing: circular median (window 9) -> moving average (window 5). Returns the pair
   (smoothed contour, raw contour).
   **Reference quirk (must be reproduced):** the median window is not centered. The reference prepends the
   last 9 values and takes `[i, i+9)`, i.e. the median over bins i-9..i-1 (a trailing window centered on
   bin i-5). A centered window shifts slopes by about 5 bins (about 14 degrees). (Correction reported by the
   maintainer after the PR #4 verification; the moving average is implemented as a centered circular
   window of 5, which is unconfirmed.)

## 4. Loft generation

1. The height sequence runs from hem to top in ring_step increments (43 rings with the Raimu config).
   `hem` and `top` are multiplied by the hips ratio s = hips_y / hips_ref; `ring_step` is not
   (heights = hem*s + k*ring_step while below top*s). Verified byte-for-byte against the reference
   (Raimu s = 1.000249995).
2. Each ring's radius = smoothed contour + ease_at(y) (linear interpolation of the profile, times
   ease_scale; front_ease is in §4.1).
3. (Confirmed: the per-ring radius is built first as smoothed contour + ease_at(y), and **that sum** is
   smoothed in the height direction; the guard is max(window-3 average, raw contour + ease_at(y)).)
   After smoothing in the height direction with a window-3 average (at the first and last ring the window
   shrinks and averages only the available rows; values are not replicated), apply the **lower guard**:
   radius = max(smoothed value, raw contour + ease_at(y)). Smoothing must not go below the measurement
   (prevents the return of static penetration. Acceptance must always be by independent measurement).
4. Vertices: with theta_i = 2*pi*i/segments,
   pos = (sin(theta) * r, y + wave, 0.008 + cos(theta) * r).
   wave = sum(amplitude_k * sin(frequency_k * theta)) * fade,
   fade = clip((wave_fade_top - y) / 0.075, 0, 1) (enters over the 75 mm on the hem side).
5. UV = (i/segments, (y-hem)/(top-hem)). Normals are the vertex sum of the **un-normalized face cross products (area-weighted)**, then normalized (the sign
   assumes the outward direction is restored by the winding flip on the attachment side; same direction as
   the current implementation).
6. (Belt constants: BELT_Y0 = 0.918, BELT_Y1 = 0.962, Raimu-scale absolute heights. The belt's loops are measured
   on the generated skirt with `_polar_loop`: the crossings of the skirt triangle edges with the 5 planes
   y-4mm..y+4mm (2 mm steps) are pooled, crossings with radius >= 0.165 are dropped, empty angle bins are
   interpolated along the circumference, and the circular kernel [1,2,3,2,1]/9 is applied; it returns
   (angles, radii). Precision note: with numpy 1.26 the plane crossings are float32 and the angle, radius and
   bin computations stay float32; `arctan2` on float32 arrays uses a SIMD (SVML) implementation whose last bits
   differ from libm (about 40% of points, up to 2 ulp), so crossings that lie on a bin boundary (all
   vertical-edge crossings lie on column angles) fall into either neighbouring bin depending on the CPU's
   implementation. The belt loop therefore cannot be reproduced bit-exactly outside the same numpy/CPU path
   (about 0.3-0.8 mm in the loop radius). Computing angle/radius/bin in float64 removes the dependence.) Port the current generation formulas for the belt and buckle as they are (belt4_geometry /
   buckle4_geometry in `tools/raimu_finish3_paint.py`; parts that follow the skirt surface; the belt must be
   rebuilt from the new skirt's contour).

### 4.1 front_ease (local ease, optional)

When front_ease > 0, add to the radius after the guard:
added amount = front_ease * exp(-0.5 * (dtheta/0.55)^2) * band(y),
where dtheta is the circumferential difference from theta=0 (front) and band(y) is a smooth trapezoidal
window over y 0.66-0.99 with 60 mm ramps at both ends. (Correction: in the reference the band height is
**not** scaled by the hips ratio.)

## 5. spec.json (output contract to attachment)

The current format as it is: `hide_prims` (list of material names) and `items` (name / npz path / prefix /
texture_png / template_material / flip_winding). skirt and belt have flip_winding = true, buckle false.
The npz and texture paths are written as **absolute paths**. In the npz, arrays are named
`<prefix>_pos` / `<prefix>_nrm` (float32 (N,3)), `<prefix>_uv` (float32 (N,2)) and `<prefix>_idx`, a **flat
uint32 array** (3 entries per triangle: 32256 for the skirt, 3072 for the belt, 120 for the buckle).

## 6. Textures

- Skirt (1024 x 1024; layout as reported by the maintainer): drawn directly into the generated UV.
  Noise is +-7% with a Gaussian blur of 1.2; the folds are a sum of sines (14 periods horizontally plus a
  3-period undulation) whose amplitude grows toward the hem (0.05 -> 0.15); the waist seam band is the top
  14 px of the image (color (24,23,30)), the hem line the bottom 10 px (color (28,27,35)), and below the
  seam band there are short ticks every 128 px (rows 18-60, color (52,50,62), width 2). Base color (38, 36, 46), weave noise (amplitude +-7%),
  vertical fold stripes, a waist seam band, and a hem line. The current implementation uses a fixed random
  seed (numpy PCG64, seed 11), but **pixel match is not required**. What is required: the same canvas size,
  the same base color, the same placement of bands and stripes, and a similar noise amplitude.
- Belt / buckle: port the current drawing (`tools/raimu_finish2_paint.py`). It is deterministic, so pixel
  match is desirable but not mandatory (structural match as above is enough).

## 7. Acceptance criteria

Golden (current Python, Raimu face1-body1 fullskin base, config defaults of §2):

| Candidate | SHA-256 of skirt_pos |
|---|---|
| ease x0.7 | 20d67c842c2d2360ffafb23c34c36a95878a82a506bfa7ca78c400a83727040e |
| ease x1.0 | 10b44967f2c65f134d1e776c821c1912d4d5a165c9eb57f3bea1ab843b06e179 |
| ease x1.3 | f68acd27f6f24f69579524f6bee80fd34a4ac78c3bb6f3e2d40f6c4244c361e4 |
| x1.0 + front 12mm | 932b40b76f583291d51de48de6dc97cb54260f976f0dd04d2a7cdf3e69261429 |

- Shape: the SHA-256 of skirt_pos (5504 vertices x 3, the float32 byte string) must match. If it does not,
  report the maximum per-vertex deviation, and it must be within 0.1 mm (the range allowed for
  floating-point operation-order differences).
- Reference values (ease x1.0): minimum radius margin 8.6 mm. Measured with vrm-pen after attachment: zero
  penetration for rest / spine bend / hips twist; at leg raise -50 degrees, 13 vertices with a deepest
  10.7 mm; at -80 degrees, 123 vertices with a deepest 18.0 mm (reproduce these).
- Performance: generation (from contour extraction to spec.json output) under 2 seconds each.

## 8. Out of scope

- Attachment (GLB assembly), sway weighting, spring value tuning.
- The top's loft (the method can be reused but the band and bin statistics differ; a separate spec).
- Shape-side correction of deep-pose penetration (slits etc.) is an undecided design matter and out of
  scope here (see SKIRT-FLUTTER-KNOWLEDGE.md section B).
