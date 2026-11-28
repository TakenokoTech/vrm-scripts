# vrm-scripts

`vrm-pen`: VRM 貫通チェック（BVH）／重み調整 CLI。仕様は `RUST-SPEC.md` 参照。

```
cargo build --release
vrm-pen check <model.vrm> --garment proto_skirt [--body Body_00_SKIN] [--poses poses.json] [--out report.json]
vrm-pen blend <in.vrm> <out.vrm> --garment proto_skirt --deltas deltas.json
```

終了コード: 0 正常 / 1 引数・読み込みエラー / 2 サニティゲート不合格。

テスト: `cargo test --release`（合成 GLB）。性能: `cargo test --release -- --ignored --nocapture perf`。
実フィクスチャ（来夢／海美）での §7 検証は未実施（ファイル未提供）。
