# vrm-scripts

`vrm-pen`: BVH-based VRM penetration check and weight-blend CLI. See `RUST-SPEC.md` for the spec.

```
cargo build --release
vrm-pen check <model.vrm> --garment proto_skirt [--body Body_00_SKIN] [--poses poses.json] [--out report.json]
vrm-pen blend <in.vrm> <out.vrm> --garment proto_skirt --deltas deltas.json
```

Exit codes: 0 ok / 1 argument or read error / 2 sanity gate failed.

Tests: `cargo test --release` (synthetic GLB). Performance: `cargo test --release -- --ignored --nocapture perf`.
Spec §7 acceptance on the real fixtures (A: Raimu, B: Umi) has been run by the maintainer and passes.

`min_clearance_mm` is `null` when every garment vertex is inside the body.

## vrm-render

```
vrm-render <model.vrm> <out_prefix>   # writes <out_prefix>-{front,back,side,face}.png
```

Fixed-framing orthographic textured renderer (no lighting, no anti-aliasing). Spec: `GATE-RENDER-SPEC.md`. Acceptance against the golden images was run by the maintainer and passes; synthetic-GLB tests: `cargo test --release --test render`.

## vrm-meshfit

```
vrm-meshfit <mesh.glb> --config config.json --candidates candidates.json [--out scores.json] [--render-dir dir]
```

Batch evaluation of hair-mesh candidates (pitch / mirror / widen / lengthen) by flat 3-view silhouette IoU. See `MESH-FIT-SPEC.md`.
Relative paths in `config.json` (tail mask, sheets) resolve against the config file's directory.
Only synthetic tests exist so far (`cargo test --release`); the §7 golden check on the Raimu fixture has not been run.
Performance check: `cargo test --release --test meshfit -- --ignored --nocapture perf`.
