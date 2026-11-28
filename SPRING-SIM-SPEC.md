# vrm-spring 仕様書（springBone 物理シミュレーション＋逆フィット）

状態：依頼先（vrm-scripts リポジトリの実装担当）向け。
目的は2つ：(1) バネの挙動を実ランタイム（three-vrm）と同じ軌跡で
オフライン再現し、プリセット探索をスクリーンショット無しで回せる
ようにする。(2) 目標の挙動（軌跡や指標）を与えると、バネの値を
自動で解く「逆フィット」をその上に載せる。

## 1. CLI

```
vrm-spring sim   <model.vrm> --job <job.json> [--out trace.json]
vrm-spring fit   <model.vrm> --job <job.json> --target <target.json> [--out result.json]
vrm-spring batch <model.vrm> --job <job.json> --presets <presets.json> [--out scores.json]
```

## 2. job.json

```json
{
  "dt": 0.0166666667,
  "steps": 90,
  "record_every": 5,
  "match": "Skirt",
  "motion": [
    {"bone": "J_Bip_C_Hips", "axis": "y",
     "keys": [[0.0, 0.0], [0.15, 0.38], [1.5, 0.38]]}
  ],
  "overrides": [
    {"match": "Skirt", "stiffness_scale": 0.6, "drag": 0.10, "gravity": 0.20}
  ]
}
```

- motion：ボーンの局所回転（ラジアン）をキーフレーム線形補間で与える。
  対象は humanoid ボーン名またはノード名。回転は静止姿勢の局所回転へ
  追加で合成する（X/Y/Z の軸指定、複数可）。
- overrides：根元名に match を含むチェーンの関節値を書き換える
  （stiffness は倍率、drag と gravity は絶対値）。既存の調整
  スクリプト（skirt_spring_tune.py）のプリセット意味論と同一。
- 記録対象は match を含むチェーンの全関節（末端の _end 含む）。

## 3. シミュレーションの意味論

- 入力は VRM の VRMC_springBone（springs／joints の stiffness・
  dragForce・gravityPower・gravityDir・hitRadius、colliders、
  colliderGroups、center）。当面の対象ファイルはコライダが球のみ・
  center が設定済み（ノード番号 0）の VRoid 書き出し形式。
  カプセルや center 未設定は未対応としてエラーにする（黙って
  近似しない）。
- 更新は three-vrm の VRMSpringBoneManager と同じ手順・同じ式に
  一致させる：関節ごとに Verlet 積分（慣性に (1−drag) を掛ける）、
  静止方向への引き戻し（stiffness）、重力（gravityDir ×
  gravityPower、center 空間での扱いを含む）、骨長の拘束、
  球コライダの押し出し（hitRadius を加算）、根元→先端の順序処理。
- 1ステップの順序：motion の回転を適用 → 全ノードのワールド行列を
  更新 → springBone を dt で1回更新 → 記録。
- 内部計算は f64。出力の軌跡はメートル、小数5桁丸め。

## 4. 参照軌跡（フィクスチャ）

`costume-line/fixtures/spring-sim/` に、実ランタイム（three-vrm、
固定 dt=1/60 で 90 ステップ、腰を 0.15 秒で 0.38 rad ひねる動き）から
採取した参照軌跡が2件ある：

- `raimu-skirt-sway-trace.json`（バネ既定値 0.5／0.05／0）
- `raimu-skirt-sway-soft-trace.json`（soft 適用後 0.30／0.10／0.20）

両者は裾関節で最大 約99mm 異なり、パラメータの識別力は十分にある。
採取手順は `costume-line/viewer-check/trace.html`（再採取可能）。

## 5. 受け入れ条件

- sim：両フィクスチャについて、全フレーム・全関節の位置誤差が
  **最大 2mm 以内**。フレーム0（初期化直後）も含む。
- batch：プリセット（overrides の組）を複数与えると、各プリセットの
  軌跡指標（§6）を返す。100 プリセット×90 ステップが 30 秒未満。
- fit：§6 の目標指標を与えると、探索したパラメータと到達指標を
  返す。参照ケース：sway-soft の軌跡から作った目標指標に対し、
  stiffness 倍率・drag・gravity を解き、指標誤差が許容内
  （§6）に収まること。

## 6. 軌跡指標と逆フィット

プリセットの良し悪しを軌跡そのものではなく指標で比べる：

- 裾代表点（match チェーン末端の平均）の、動きに対する最大遅れ角
- 静止までの整定時間（代表点の振幅が初期の 5% を切る時刻）
- 代表点の最大変位と、最終フレームの垂れ量（静止形との差）

fit はこの指標ベクトルと目標の差を最小化する（パラメータは
stiffness 倍率・drag・gravity の3〜6次元。手法は実装側に委ねるが、
評価回数と最終誤差を出力に含めること）。

## 7. 範囲外・注意

- 描画はしない（軌跡と指標だけ）。見た目の最終確認は実ランタイム。
- スキニングされたメッシュ頂点のシミュレーションはしない
  （関節軌跡まで。頂点は vrm-pen／vrm-render 側の仕事）。
- three-vrm のバージョンが変わると参照軌跡は取り直しになる。
  フィクスチャには採取時のライブラリで生成したことを明記する。
