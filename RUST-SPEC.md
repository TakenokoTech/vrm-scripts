# Rust 化仕様書：VRM 貫通チェック／重み調整ツール

対象読者：実装を担当するコーディングエージェント。
背景の正本は本ファイル。数値の根拠は `DESIGN-VRM.md` と
`penetration_fix.py`（現行 Python 実装。本仕様の意味論の正本）。

## 1. 目的と範囲

VRoid が書き出した VRM（glTF 2.0 + VRMC_vrm 1.0）に後付けした生成衣装
（例：スカート）が、ポーズを付けたときに体へ貫通するかを高速に判定し、
必要なら重み（JOINTS_0 / WEIGHTS_0）を書き換えたコピーを出す CLI ツール。

- 判定（check）が本丸。現行 Python は 5 ポーズ一式で約 55 秒かかる。
  Rust 版の目標は **同一条件で 2 秒未満**（BVH 等の空間索引を使う）。
- 是正（blend）は「指定した頂点へ指定した関節の重みを足す」原語だけを
  提供する。是正の方針（どの頂点にどれだけ足すか）は呼び出し側
  （Python スクリプトや人間）が決める。理由：重み混ぜ方式の是正は
  実測で効果なしと確定済み（§7）で、方針はまだ研究対象のため、
  ツール側に固定しない。
- 対象外：布シミュレーション、.vroid の読み書き、レンダリング。

## 2. インターフェース（CLI）

バイナリ名：`vrm-pen`（仮。変更可だがサブコマンド名と引数は固定）。

### 2.1 check

```
vrm-pen check <model.vrm> --garment <material名の部分文字列> \
    [--body <material名の部分文字列>] [--poses <poses.json>] \
    [--out <report.json>]
```

- `--body` の既定値：`Body_00_SKIN`（体の肌 prim のマテリアル名）。
- `--garment` は必須。マテリアル名に部分文字列を含む prim を衣装とする
  （最初に一致した prim を使う。現行実装と同じ）。
- `--poses` 省略時は §4 の標準 5 ポーズ。
- 結果は JSON で stdout（`--out` 指定時はファイルにも）へ出す（§5）。
- 終了コード：正常 0／サニティゲート不合格 2／引数・読み込みエラー 1。

### 2.2 blend

```
vrm-pen blend <in.vrm> <out.vrm> --garment <部分文字列> --deltas <deltas.json>
```

- deltas.json：`[{"vertex": 123, "joint": "J_Bip_L_UpperLeg", "add": 0.25}, ...]`
  - `vertex` は衣装 prim の頂点インデックス（0 始まり）。
  - `joint` は関節のノード名。衣装 prim が属する skin の joints 内で解決する。
  - `add` はその関節の重みシェアへ足す量（0.0–1.0）。適用後の処理は §6。
- 出力は入力のコピーに重みだけを差し替えたもの。書き込み規則は §6.2。

## 3. スキニングの意味論（現行実装と一致させること）

- ノードのワールド行列はファイルの TRS（または matrix）だけから組む。
  表示用の補正（腕を下げる等）は一切入れない。
- ポーズの適用：対象ノードの `rotation` を `q_pose ⊗ q_rest`
  （Hamilton 積、q_pose が外側）で置き換える。回転は軸・角度（度）で
  与えられ、クォータニオン化は `axis * sin(θ/2), cos(θ/2)`。
- 頂点のスキニングは、その prim が属する mesh の node に付いた skin の
  inverseBindMatrices を使う（mesh ごとに skin が分かれている。
  体の skin の行列を衣装に流用しないこと — 静止ポーズでは一致するが
  意味論としては prim 自身の skin が正）。
- 線形ブレンドスキニング：`p' = Σ w_k * (W_{j_k} * IBM_{j_k}) * p`。
  JOINTS_0 / WEIGHTS_0 は格納されている 4 本をそのまま使う（再正規化しない）。
- **サニティゲート**：ポーズなし（恒等）で体の prim をスキニングし、
  ファイルの POSITION との最大変位が **1mm 未満**でなければ不合格として
  終了コード 2。参照ファイルでの実測値は最大 0.674mm。

## 4. 標準ポーズ集合

| 名前 | 回転（ノード名：軸 X=(1,0,0) / Y=(0,1,0)、角度は度） |
|---|---|
| rest | なし |
| spine_bend | J_Bip_C_Spine: X +20、J_Bip_C_Chest: X +10 |
| hips_twist | J_Bip_C_Hips: Y +30 |
| leg_raise_L | J_Bip_L_UpperLeg: X −50、J_Bip_L_LowerLeg: X +25 |
| leg_raise_L_deep | J_Bip_L_UpperLeg: X −80、J_Bip_L_LowerLeg: X +40 |

poses.json の形式：`{"<名前>": {"<ノード名>": [<軸x>, <軸y>, <軸z>, <角度deg>]}}`。
control ポーズ（rest / spine_bend / hips_twist）は「素の状態で貫通ゼロが
前提」の確認用、leg_raise 系が是正対象のポーズ、という役割分担も仕様とする。

## 5. 貫通判定の意味論と出力

ポーズごとに、衣装の全頂点について：

- 体の prim（ポーズ適用後の三角形群）への**符号なし最短距離**（厳密な
  点‐三角形距離。面の内部なら面距離、外部なら辺・頂点への距離）。
- **内側判定**：頂点から +x 方向と +z 方向へレイを飛ばし、両方向とも
  体の三角形との交差回数が奇数なら内側（Möller–Trumbore、
  `t > 1e-7`、`|det| > 1e-10` のヒットのみ数える）。
- 集計：`inside_count`（内側の頂点数）、`deepest_mm`（内側頂点の距離の
  最大、mm）、`min_clearance_mm`（外側頂点の距離の最小、mm）、
  `inside_indices`（内側頂点のインデックス列）。

出力 JSON の形：

```json
{"model": "<path>", "garment": "<material名>", "poses": {
  "rest": {"inside_count": 0, "deepest_mm": 0.0, "min_clearance_mm": 6.9,
           "inside_indices": []},
  "leg_raise_L": {"inside_count": 13, "deepest_mm": 10.7,
                  "min_clearance_mm": 1.2, "inside_indices": [/* 13件 */]}
}}
```

数値の精度：内部計算は f64。距離は BVH 等で厳密な最近傍を求めること
（近似で候補を絞る場合も、最終距離は厳密値と 0.1mm 以内で一致させる）。

## 6. blend の意味論

### 6.1 重みの書き換え

頂点ごとに：現在の 4 本の重みを辞書化し、指定関節のシェアに `add` を
足し（上限 0.9 でクランプ）、残りを `(1 − 新シェア) / (1 − 旧シェア)` で
一律に縮め、上位 4 本に切り直して合計 1 に正規化する。指定のない頂点は
変更しない。

### 6.2 GLB の書き込み規則（必須）

- 既存の bufferView / accessor は**一切動かさない**。新しい
  JOINTS_0 / WEIGHTS_0 のバイト列を BIN の末尾へ 4 バイト整列で追加し、
  新しい accessor を追加して、対象 prim の attributes 参照だけを差し替える。
- それ以外の JSON と BIN の内容は入力と同一に保つ。
- 書き込み後に再パースし、対象 prim の JOINTS_0 / WEIGHTS_0 の
  要素数が POSITION の要素数と一致することを確認できなければ失敗とする。
  （過去に要素数の計算違いで壊れたファイルを出した事故がある。）

## 7. 受け入れ条件（検証フィクスチャ）

以下の2ファイルで check を実行し、期待値と一致すること。
**inside_count は完全一致、deepest_mm / min_clearance_mm は ±0.5mm 以内。**

### フィクスチャ A：来夢スカート
入力：`costume-line/prototypes/raimu-face1body1-proto-skirt.vrm`
（garment = `proto_skirt`、頂点 5,504）

| ポーズ | inside | deepest | clearance |
|---|---|---|---|
| rest | 0 | – | 6.9mm |
| spine_bend | 0 | – | 6.3mm |
| hips_twist | 0 | – | 6.9mm |
| leg_raise_L | 13 | 10.7mm | 1.2mm |
| leg_raise_L_deep | 123 | 18.9mm | 0.7mm |

### フィクスチャ B：海美スカート
入力：`costume-line/prototypes/umi-trim3-proto-skirt.vrm`
（garment = `proto_skirt`）

| ポーズ | inside | deepest |
|---|---|---|
| rest / spine_bend / hips_twist | 0 | –（clearance 最小 6.9mm） |
| leg_raise_L | 27 | 7.6mm |
| leg_raise_L_deep | 131 | 24.0mm |

### 性能
フィクスチャ A の check（5 ポーズ一式）が、こちらの VM 相当
（共有 1.5 コア）で **2 秒未満**。参考：現行 Python は約 55 秒。

### 参考：是正方式の実測（blend の使い方の注意）
「貫通した頂点と近傍へ脚（UpperLeg）の重みを段階的に足す」方式は、
フィクスチャ A で反復するほど悪化した（leg_raise_L の貫通
13 → 104、最深 10.7 → 42.8mm）。閉じた円錐面を骨の回転だけで
布らしく動かすことの限界と判断し、この方式は採用しない。
blend 原語は将来の別方式（形状側の余裕の再生成、コライダー駆動の
ランタイム確認など）のために残す。

## 8. 実装メモ

- 言語：Rust。GLB の読み込みは `gltf` クレートでも、自前の
  JSON + BIN パースでもよい（依存を増やすより、読み取り専用なら
  自前パースが軽い）。JSON は `serde_json`。
- 空間索引：三角形群に対する BVH を自作するか `bvh` クレートを使う。
  ポーズごとに体の三角形は変わるので、BVH はポーズごとに構築する
  （構築自体はミリ秒級のはず）。
- 並列化：ポーズ間・頂点間は独立。rayon 等で並列化してよいが、
  判定結果（特に inside_count）が直列実行と一致すること。
- テスト：§7 のフィクスチャをそのまま受け入れテストにする。
  フィクスチャの VRM は配布物ではないので、テストデータとして
  リポジトリに含めず、パス参照で読む形でよい。
