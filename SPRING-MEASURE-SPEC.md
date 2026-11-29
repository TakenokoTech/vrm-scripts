# vrm-spring 測定拡張 仕様書（ブラウザ測定のオフライン化）

状態：依頼先（vrm-scripts リポジトリの実装担当）向け。
土台は SPRING-SIM-SPEC.md（vrm-spring の sim／fit／batch）。本書は
その拡張で、現在ブラウザ（three-vrm）で回している「落ち着き／
ポーズ落ち着き／通し再生」の測定を、ブラウザ無しで再現する
ダンプ機能を追加する。出力ダンプは vrm-raycount（RAYCOUNT-SPEC.md）
がそのまま読める形式で、測定サイクル全体をオフライン化する。

SPRING-SIM-SPEC §7 は「スキニング頂点は扱わない」としていたが、
本拡張のダンプモードに限ってその範囲を広げる。既存の
sim／fit／batch の意味論は一切変えない。

## 1. CLI（vrm-spring にサブコマンド追加）

```
vrm-spring dump-rest  <model.vrm> [--steps 300] [--out dump.json]
vrm-spring dump-posed <model.vrm> --pose <pose.json> [--steps 300] [--out dump.json]
vrm-spring dump-play  <model.vrm> --play <play.json> [--out dump.json]
```

- `--out` 省略時は標準出力へ出す。
- エラー時は標準エラーへ理由を出し、終了コード 1。

## 2. 入力形式（ポーズ／再生）

現行ハーネス（costume-line/viewer-check/posesettle.html）が消費する
形式そのものを使う。

pose.json（静止ポーズ1つ）：

```json
{"bones": {"hips": [qx, qy, qz, qw], "leftUpperLeg": [qx, qy, qz, qw]},
 "hipsPos": [x, y, z]}
```

- `bones` のキーはヒューマノイドボーン名（hips／spine／leftUpperLeg
  など）、値はそのボーンの**正規化リグでの局所回転**を表す四元数
  [x, y, z, w]。
- `hipsPos` は正規化 hips ノードの位置（メートル、モデル空間）。

play.json（再生）：`{"frames": [pose と同じ形のオブジェクト, ...]}`
フレームは 60fps 等間隔（採取側の規約）。本ツールはフレーム列を
そのまま順に適用するだけで、時間の再解釈はしない。

## 3. 処理の意味論

参照実装は costume-line/viewer-check/lib に同梱の three-vrm
（@pixiv/three-vrm-core v3.3.1 の springBone 実装を含む）。
ばねコアの意味論は SPRING-SIM-SPEC §3 のとおりで、本書は差分だけ
を定める。

### 3.1 ステップ進行（DT = 1/60 固定）

現行ページのループの転写：

- dump-rest：ポーズを適用せず、ロード直後の状態から
  `update(DT)` を steps 回（既定 300）。
- dump-posed：ポーズを1回適用し、`update(DT)` を steps 回。
- dump-play：各フレームについて「ポーズ適用 → `update(DT)` を1回」。
  全フレーム処理後にダンプする。

`update` は three-vrm の `vrm.update(dt)` のうち、ヒューマノイドの
正規化→生リグ伝播と springBoneManager.update(dt) を指す
（表情・視線など骨とばねに影響しない部分は範囲外）。

ポーズ適用（posesettle.html の applyPose の転写）：

- `bones` に挙がったボーンだけ、正規化ノードの局所回転を四元数で
  上書きする。挙がっていないボーンは静止姿勢の局所回転のまま。
- 正規化 hips ノードの位置を `hipsPos` に設定する。
- その後にワールド行列を更新してからステップへ入る。

### 3.2 正規化→生リグ伝播

three-vrm 3.3.1 の VRMHumanoid／VRMRig の伝播と一致させること
（静止姿勢のオフセットを含む）。フィクスチャの body 頂点が
生リグでスキニングされるため、伝播のずれは §5 の頂点照合で
検出される。仕様の最終判断はフィクスチャ側にある。

### 3.3 コライダー：カプセルとインサイドの追加（本拡張の要点1）

現行 vrm-spring は球コライダーのみ対応で、カプセルはエラーに
なる。対象モデル（§4）は**インサイドのカプセル**を2つ含むため、
次を追加する：

- カプセル形状（通常／インサイドとも）。
- インサイド形状（球／カプセルとも）：関節の尾部を形状の**内側**に
  保つ押し戻し。通常形状は外側に保つ押し出し。
- 判定と押し戻しの正確な式（hitRadius の扱い、境界での振る舞いを
  含む）は three-vrm-core 3.3.1 の VRMSpringBoneCollider と
  マネージャの衝突パスの実装を正とする。フィクスチャのモデルで
  前面チェーン（グループ 12／13）にインサイドカプセルが効いて
  おり、未対応・誤対応は §5 の個数照合で必ず落ちる。
- center 未設定など、土台仕様がエラーとする構成は本拡張でも
  エラーのまま（黙って近似しない）。

### 3.4 スキニングとダンプ（本拡張の要点2）

ステップ完了後に、現行ページと同じダンプ JSON を出す：

- シーン走査順に SkinnedMesh を列挙し、次で分類する
  （posesettle.html の転写）：
  - マテリアル名（小文字化）のいずれかが `skirt` を含む → kind "skirt"
  - いずれかが `Body_00_SKIN` を含む → kind "body"
  - どちらでもないメッシュは出さない。
  - アウトライン側のマテリアル（名前末尾 `(Outline)`）を含む
    メッシュも、同じ分類でそのまま出す（現行ダンプと同じ構成）。
- 頂点位置は SkinnedMesh.getVertexPosition の意味論：
  骨行列（ワールド行列 × 逆バインド行列）による4影響の線形
  ブレンドスキニングの後、メッシュのワールド行列を適用した
  ワールド座標。内部計算は f64、出力は小数5桁丸め（現行どおり）。
- idx：dump-posed／dump-play では body のみジオメトリの index
  配列を出し、skirt は null。dump-rest では idx キー自体を
  出さない（settle.html のダンプに合わせる）。
- joints：springBoneManager の関節のうち、骨名に `Skirt` を
  含むもののワールド位置（丸めなし）。順序はマネージャの
  反復順。
- 先頭フィールド：`model` は引数のモデルパス文字列そのまま、
  `steps` は --steps の値（dump-play でも同じ。現行ダンプの
  記録方法に合わせる）。

## 4. フィクスチャ

`costume-line/fixtures/spring-measure/`：

- `model-drapeT3-sotai.vrm` — 対象モデル（MD5
  `003e7762e9afc8ea44bcdcc4606d085d`）。確定形T3の素体版。
  インサイドカプセル2件（前面囲い）を含む。
- `pose-kiss-squat-a.json` — 屈伸ポーズ（MD5
  `ddced45aefccadb41158569a31a293dd`）。
- `play-kiss-squat-a.json` — 同じ屈伸の通し再生 401 フレーム
  （MD5 `b1b52a26d553ce787718e66ba0003f80`）。
- `golden/rest-T3.json` — settle.html（300ステップ）の出力。
- `golden/posed-T3.json` — posesettle.html（ポーズ＋300ステップ）。
- `golden/play-T3.json` — posesettle.html（401フレーム再生）。
- `expected-raycount.json` — golden を vrm-raycount に通した
  正解値（rest 0／posed 490・前面136／play 103・前面34）。

golden は 2026-11-29 に現行ハーネス（run_settle.py／
run_posesettle.py、同梱 lib）で採取した。

## 5. 受け入れ条件

対象モデルとポーズ／再生で3モードを実行し：

1. **関節**：golden との位置誤差が全関節で最大 2mm 以内
   （SPRING-SIM-SPEC §5 と同じ物差し）。
2. **頂点**：golden との位置誤差が最大 1mm 以内・平均 0.1mm
   以内。実測した最大・平均を報告に含めること。
3. **個数**：出力ダンプを vrm-raycount に通し、inside／front／
   ring_bands／angle_bands が `expected-raycount.json` と
   **完全一致**すること。
   - 境界条項：体表面から 0.5mm 以内にある頂点は、浮動小数の
     揺れで内側判定が反転しうる。個数が食い違う場合、その差分
     頂点がすべて golden 側で体表面 0.5mm 以内にあることを
     列挙で示せば、その件は合格扱いとする（RAYCOUNT-SPEC の
     境界条項と同じ考え方）。
4. **速度**：3モード合計で 10 秒以内（この VM 相当）。
   ブラウザ経路は1件あたり数十秒〜数分かかることがあり、
   それを置き換えるのが目的。
5. 既存の sim／fit／batch の受け入れ（SPRING-SIM-SPEC §5）が
   引き続き通ること（回帰なし）。

## 6. 範囲外

- VRMA ファイルの直接入力。入力はパイプラインが既に使っている
  ポーズ／再生 JSON とする（VRMA からのサンプリングは採取側の
  既存手順）。将来拡張としてなら別途仕様を切る。
- 描画・写真。見た目の最終確認は実ランタイム側。
- three-vrm のバージョンが変わったら golden は取り直しになる
  （土台仕様と同じ）。
