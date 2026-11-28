# Rust port spec: VRM penetration check / weight adjustment tool

Audience: the coding agent doing the implementation.
This file is the source of truth for background. The rationale for the numbers is in `DESIGN-VRM.md` and
`penetration_fix.py` (the current Python implementation, which is the source of truth for the semantics).

## 1. Purpose and scope

A CLI tool that quickly decides whether a generated garment (e.g. a skirt) added to a VRM exported by VRoid
(glTF 2.0 + VRMC_vrm 1.0) penetrates the body when posed, and, if needed, writes a copy with rewritten weights
(JOINTS_0 / WEIGHTS_0).

- The check is the main feature. The current Python takes about 55 s for the 5-pose set.
  The Rust target is **under 2 s under the same conditions** (use a spatial index such as a BVH).
- The fix (blend) provides only one primitive: "add the weight of a given joint to given vertices".
  The fixing policy (which vertices, how much) is decided by the caller (a Python script or a human).
  Reason: fixing by weight mixing has been measured to have no effect (§7), and the policy is still
  under research, so it is not hard-coded in the tool.
- Out of scope: cloth simulation, reading/writing .vroid, rendering.

## 2. Interface (CLI)

Binary name: `vrm-pen` (provisional; may change, but subcommand names and arguments are fixed).

### 2.1 check

```
vrm-pen check <model.vrm> --garment <substring of material name> \
    [--body <substring of material name>] [--poses <poses.json>] \
    [--out <report.json>]
```

- `--body` default: `Body_00_SKIN` (material name of the body skin prim).
- `--garment` is required. The garment is the prim whose material name contains the substring
  (the first matching prim is used, as in the current implementation).
- If `--poses` is omitted, the standard 5 poses of §4 are used.
- The result is written as JSON to stdout (and also to a file if `--out` is given) (§5).
- Exit codes: 0 success / 2 sanity gate failed / 1 argument or load error.

### 2.2 blend

```
vrm-pen blend <in.vrm> <out.vrm> --garment <substring> --deltas <deltas.json>
```

- deltas.json: `[{"vertex": 123, "joint": "J_Bip_L_UpperLeg", "add": 0.25}, ...]`
  - `vertex` is the vertex index in the garment prim (0-based).
  - `joint` is a joint node name, resolved within the joints of the skin the garment prim belongs to.
  - `add` is the amount added to that joint's weight share (0.0-1.0). Post-processing is in §6.
- The output is a copy of the input with only the weights replaced. Write rules are in §6.2.

## 3. Skinning semantics (must match the current implementation)

- Node world matrices are built only from the TRS (or matrix) in the file.
  No display-time corrections (e.g. lowering the arms) are applied.
- Applying a pose: replace the target node's `rotation` with `q_pose ⊗ q_rest`
  (Hamilton product, q_pose on the outside). Rotations are given as axis and angle (degrees);
  the quaternion is `axis * sin(θ/2), cos(θ/2)`.
- Vertices are skinned with the inverseBindMatrices of the skin attached to the node of the mesh the prim
  belongs to (each mesh has its own skin. Do not reuse the body skin's matrices for the garment — they
  agree at rest, but semantically the prim's own skin is correct).
- Linear blend skinning: `p' = Σ w_k * (W_{j_k} * IBM_{j_k}) * p`.
  Use the stored 4 JOINTS_0 / WEIGHTS_0 entries as-is (do not renormalize).
- **Sanity gate**: skin the body prim with no pose (identity); if the maximum displacement from the file's
  POSITION is not **below 1 mm**, fail and exit with code 2. Measured on the reference file: max 0.674 mm.

## 4. Standard pose set

| Name | Rotations (node name: axis X=(1,0,0) / Y=(0,1,0), angle in degrees) |
|---|---|
| rest | none |
| spine_bend | J_Bip_C_Spine: X +20, J_Bip_C_Chest: X +10 |
| hips_twist | J_Bip_C_Hips: Y +30 |
| leg_raise_L | J_Bip_L_UpperLeg: X -50, J_Bip_L_LowerLeg: X +25 |
| leg_raise_L_deep | J_Bip_L_UpperLeg: X -80, J_Bip_L_LowerLeg: X +40 |

poses.json format: `{"<name>": {"<node name>": [<axis x>, <axis y>, <axis z>, <angle deg>]}}`.
The control poses (rest / spine_bend / hips_twist) assume zero penetration in the raw state and exist for
confirmation; the leg_raise poses are the ones to fix. This split of roles is also part of the spec.

## 5. Penetration semantics and output

For each pose, for every garment vertex:

- **Unsigned shortest distance** to the body prim (posed triangles) — the exact point-triangle distance
  (face distance if the projection is inside the face, otherwise distance to an edge or vertex).
- **Inside test**: cast rays from the vertex in the +x and +z directions; the vertex is inside if both
  directions cross an odd number of body triangles (Möller–Trumbore; count only hits with
  `t > 1e-7` and `|det| > 1e-10`).
- Aggregates: `inside_count` (number of inside vertices), `deepest_mm` (maximum distance of inside
  vertices, mm), `min_clearance_mm` (minimum distance of outside vertices, mm),
  `inside_indices` (indices of inside vertices).

Output JSON shape:

```json
{"model": "<path>", "garment": "<material name>", "poses": {
  "rest": {"inside_count": 0, "deepest_mm": 0.0, "min_clearance_mm": 6.9,
           "inside_indices": []},
  "leg_raise_L": {"inside_count": 13, "deepest_mm": 10.6,
                  "min_clearance_mm": 0.5, "inside_indices": [/* 13 items */]}
}}
```

Precision: internal computation is f64. Distances must be exact nearest-neighbor via a BVH or similar
(if candidates are narrowed approximately, the final distance must agree with the exact value to within 0.1 mm).

## 6. blend semantics

### 6.1 Rewriting weights

Per vertex: turn the current 4 weights into a dictionary, add `add` to the specified joint's share
(clamped to 0.9 maximum), shrink the rest uniformly by `(1 - new share) / (1 - old share)`, cut back to the
top 4 and normalize to a sum of 1. Vertices not specified are unchanged.

### 6.2 GLB write rules (mandatory)

- Do **not move any** existing bufferView / accessor. Append the new JOINTS_0 / WEIGHTS_0 bytes to the end
  of the BIN with 4-byte alignment, add new accessors, and replace only the attribute references of the
  target prim.
- Keep all other JSON and BIN content identical to the input.
- After writing, re-parse and fail unless the element counts of the target prim's JOINTS_0 / WEIGHTS_0
  match the element count of POSITION. (A past element-count miscalculation produced a broken file.)

## 7. Acceptance criteria (verification fixtures)

Run check on the following two files and match the expected values.
**inside_count must match exactly; deepest_mm / min_clearance_mm within ±0.5 mm.**

### Fixture A: Raimu skirt

(Distance values were corrected after a sign error in the Python reference's point-triangle distance was found;
the inside counts are unchanged.)
Input: `costume-line/prototypes/raimu-face1body1-proto-skirt.vrm`
(garment = `proto_skirt`, 5,504 vertices)

| Pose | inside | deepest | clearance |
|---|---|---|---|
| rest | 0 | - | 6.9mm |
| spine_bend | 0 | - | 6.2mm |
| hips_twist | 0 | - | 6.9mm |
| leg_raise_L | 13 | 10.6mm | 0.5mm |
| leg_raise_L_deep | 123 | 18.9mm | 0.1mm |

### Fixture B: Umi skirt
Input: `costume-line/prototypes/umi-trim3-proto-skirt.vrm`
(garment = `proto_skirt`)

| Pose | inside | deepest |
|---|---|---|
| rest / spine_bend / hips_twist | 0 | - (minimum clearance 6.9mm) |
| leg_raise_L | 27 | 7.4mm |
| leg_raise_L_deep | 131 | 24.0mm |

### Performance
Check on fixture A (all 5 poses) in **under 2 seconds** on our VM equivalent (1.5 shared cores).
For reference: the current Python takes about 55 s.

### Reference: measured results of the fix approach (note on using blend)
The approach of "gradually adding the leg (UpperLeg) weight to penetrating vertices and their neighbors"
got worse with more iterations on fixture A (leg_raise_L penetration 13 -> 104, deepest 10.7 -> 42.8 mm).
We concluded this is the limit of making a closed conical surface move like cloth through bone rotation
alone, so this approach is not adopted. The blend primitive is kept for future approaches (regenerating
margin on the shape side, runtime checks driven by colliders, etc.).

## 8. Implementation notes

- Language: Rust. GLB loading may use the `gltf` crate or a hand-written JSON + BIN parser
  (for read-only use a hand-written parser is lighter than adding a dependency). Use `serde_json` for JSON.
- Spatial index: write your own BVH over the triangles or use the `bvh` crate. The body triangles change per
  pose, so build the BVH per pose (construction should take milliseconds).
- Parallelism: poses and vertices are independent. rayon etc. may be used, but the results (especially
  inside_count) must match serial execution.
- Tests: use the §7 fixtures directly as acceptance tests. The fixture VRMs are not distributable, so do not
  include them in the repository as test data; reading them by path is fine.
