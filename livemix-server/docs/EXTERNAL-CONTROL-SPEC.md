# ライブミックス外部制御仕様書（EXTERNAL-CONTROL-SPEC v2）

作成：2026-12-01（v1）／ 改訂：2026-12-01（v2、gRPC-Web 前提へ組み替え）
対象：来夢単独ビューア（slug: `lai-meng-vrmbiyua`）のライブミックス機能
承認：ユーザー（2026-12-01「ライブモーションを外から操作出来るようにしたい」「gRPC-webのイメージだった」）
位置づけ：**設計のみ**。本書は外注・実装の入力であり、実装は本書のフェーズ分け（§7）に従って別途行う。

改訂履歴：
- v1：ビューア⇔中継サーバ（ブリッジ）を WebSocket 独自プロトコルでつなぐ設計
- v2：ユーザーの指定により、ビューア⇔サーバ間を **gRPC-Web** に変更。双方向ストリーム前提の設計を、gRPC-Web の制約（§1.2）に合わせて組み替えた。状態の正本をサーバに置く方針、REST 正／MCP 薄アダプタ、フェーズ分けは v1 から維持

## 1. 目的と全体構成

### 1.1 目的

ライブミックス（ビューア内の層ミキサー）を、ビューアの画面操作なしに**外のプログラムから操作できる**ようにする。

- AI（会話・演出ロジック）から「手を振る」「喜の表情にする」等の離散操作ができる
- モデルと状態は **gRPC 系（ネイティブ gRPC ／ gRPC-Web）** でつなぎ、パラメーターの連続変更と状態の常時購読ができる
- 状態と AI は **REST か MCP** でつなぐ（§5 で役割分担を定義、どちらを正にするかは未決 §8）

### 1.2 通信方式の確定事項（gRPC-Web）

ビューアはブラウザ上で動くため、ネイティブ gRPC（HTTP/2 トレーラ前提）を直接は話せない。よって **ビューアは gRPC-Web クライアントとしてサーバに直接つなぐ**（v1 の WebSocket 独自プロトコルは採らない）。

gRPC-Web の制約（本設計の前提として明記する）：

- 使えるのは **unary と server-streaming のみ**。**クライアント→サーバのストリーミング（client-streaming／双方向ストリーム）は不可**
- したがって v1 の「双方向ストリーム1本で連続送信＋購読を担う」設計は成立しない。本書では次のように組み替える：
  - サーバ→ビューアへの状態・パラメーター配信は **server-streaming** で行う
  - ビューア→サーバへの通知（画面操作の報告・接続維持）は **unary** で行う
  - 連続送信が要る外部コントローラ（ネイティブ側）は **通常の gRPC 双方向ストリーム**でサーバに接続し、サーバがビューア向け server-stream へ中継する
- サーバ側は gRPC-Web を受けられる構成が要る：gRPC-Web 対応のサーバ実装（イン・プロセス）か、gRPC-Web プロキシ（例：Envoy の grpc-web フィルタ）をネイティブ gRPC サーバの前に置く。選定は未決（§8-1）
- ブラウザから別オリジンへ接続するため、サーバ側に **CORS 設定**（gRPC-Web の content-type とメタデータヘッダの許可）が要る

サーバ（v1 で「ブリッジ」と呼んだ中継サーバ）は引き続き置くが、役割は「WebSocket 中継」ではなく **状態の正本保持＋プロトコル変換（ネイティブ gRPC ⇔ gRPC-Web）＋ REST/MCP の提供** になる。

### 1.3 構成図

```text
┌─────────────┐  gRPC (bidi stream)     ┌──────────────────┐
│ 演出コントローラ │◄──────────────────────►│                  │
│ (ネイティブ)    │  パラメーター連続送信     │                  │
└─────────────┘  状態購読・ハートビート   │                  │
                                          │      サーバ        │  gRPC-Web
┌─────────────┐  REST (HTTP/JSON)       │  ・状態の正本保持   │  server-streaming ▼ 状態配信
│ AI / スクリプト │◄──────────────────────►│  ・gRPC/gRPC-Web/ │  unary         ▲ 画面操作の報告
└─────────────┘  離散操作・状態取得       │    REST/MCP を提供 │◄──────────────►┌──────────────┐
                                          │                  │                │ ビューア        │
┌─────────────┐  MCP (tools)            │                  │                │ (ブラウザ)     │
│ AI (LLM)     │◄──────────────────────►│                  │                │ window.       │
└─────────────┘  ツール呼び出し           └──────────────────┘                │ MotionLayers  │
                                                                             └──────────────┘
```

- **状態の正本はサーバ**に置く。ビューアは「現在の目標パラメーター」をサーバから受けて描画に反映する実行側。ビューアが単独で（画面操作で）変更した内容も unary でサーバへ報告し、サーバ側の状態と常に一致させる
- gRPC コントローラと REST/MCP のクライアントが同時に操作しても、最終状態はサーバの保持する1つに収束する（競合規則は §2.3）
- ビューアが複数開かれている場合は「制御対象ビューア」は1つを既定とし、サーバが接続時にセッションを識別する（複数同時制御は v1 の対象外、§8）

## 2. 状態モデル

### 2.1 パラメーター一覧（ビューア実装と 1:1 対応）

現行ビューアの `window.MotionLayers.getParams()` が返す値そのものが状態の核。型・範囲・既定値は実装の実測値：

| 名前 | 型 | 範囲 | 既定値 | 意味 | ビューア対応 |
|---|---|---|---|---|---|
| `base` | float | 0.0–1.0 | 1.0 | 土台層（体重移動の待機）の強さ | `params.base` |
| `breathOn` | bool | — | true | 呼吸層のオンオフ | `params.breathOn` |
| `breath` | float | 0.0–1.0 | 0.35 | 呼吸層の強さ | `params.breath` |
| `gesture` | float | 0.0–1.0 | 0.85 | 仕草層の共通の強さ | `params.gesture` |
| `emotion` | string (enum) | 下記 | `""`（なし） | 感情（表情プリセット名） | `params.emotion` |
| `emotionW` | float | 0.0–1.0 | 0.8 | 感情（表情）の強さ | `params.emotionW` |

`emotion` の enum（VRM 表情プリセットに対応）：`""`（なし）/ `happy`（喜）/ `angry`（怒）/ `sad`（哀）/ `relaxed`（楽）/ `surprised`（驚き）

補足（実装の実測）：

- 仕草層の内部の重みは `gesture × 2.5` を上限にランプする（ビューア内部の倍率）。外部 API では 0.0–1.0 のパラメーター値だけを扱い、倍率はビューア内部の事情として外に出さない
- すべてのパラメーター変更はビューア内で **約0.3秒の線形ランプ** で重みに反映される（仕草の立ち上がりは0.15秒）。外部から高頻度に値を送ってもポーズは跳ばない設計が既にある
- 範囲外の値はサーバ側でクランプ（0.0–1.0）してからビューアへ渡す。enum 外の `emotion` はエラーにする（黙って無視しない）

### 2.2 再生状態・層の状態

パラメーターに加えて、状態として公開するもの：

| 名前 | 型 | 意味 |
|---|---|---|
| `layerModeOn` | bool | ライブミックス自体がオンか（ビューアの `isOn()`） |
| `building` | bool | オン直後の素材読み込み・準備中か（数秒かかる） |
| `activeGesture` | string \| null | 再生中の仕草名（`wave` / `nod` / `clap`）。仕草はワンショットで、終了すると null に戻る |
| `gesturePhase` | enum | 仕草の局面：`idle` / `in`（立ち上がり）/ `play` / `out`（フェードアウト） |
| `viewerConnected` | bool | サーバにビューアが接続しているか（ビューア向け server-stream の接続有無で判定） |
| `seq` | uint64 | 状態スナップショットの通し番号（§3.3 の同期用） |
| `updatedAt` | timestamp | 最終更新時刻（サーバ側の時計） |

仕草（発火できる名前、現行3種）：

| 名前 | 中身 | 担当範囲 | 繰り返し |
|---|---|---|---|
| `wave` | 手振り（waving-cute） | 腕＋頭＋指 | 3回 |
| `nod` | 頷き（agreeing-cute2） | 頭＋体幹 | 1回 |
| `clap` | 拍手（clapping-cute） | 腕＋指 | 2回 |

層の構成（参考）：土台＝全身（腰の移動含む、常時ループ）／呼吸＝体幹・頭・腕・指への重ね／仕草＝担当範囲だけに重なるワンショット／感情＝表情のみ（VRMA の外）。

### 2.3 競合・上書きの規則

- パラメーターは **last-write-wins**（最後に書いたクライアントの値が正）。書き込み元（gRPC コントローラ / REST / MCP / ビューア画面）を状態に記録し、購読側へ「誰が変えたか」を含めて通知する
- 仕草の発火はキューに積まない：再生中に別の仕草が発火されたら、現行実装どおり即座に切り替える（現在の `trigger` の挙動を正とする）
- `layerModeOn=false` の間のパラメーター書き込みは受理して保持するが、描画への反映は次にオンになった時点から。仕草の発火はオフの間はエラー（`FAILED_PRECONDITION` 相当）を返す

## 3. gRPC 設計

### 3.1 サービス分割（gRPC-Web 前提）

サービスは2つに分ける：

| サービス | 利用者 | 輸送 | 使える呼び出し形 |
|---|---|---|---|
| `LiveMixViewer` | ビューア（ブラウザ） | **gRPC-Web** | unary と server-streaming のみ（proto 上も双方向・client-streaming を定義しない） |
| `LiveMixController` | 演出コントローラ（ネイティブ） | ネイティブ gRPC | 双方向ストリームを含む全形 |

分ける理由：

1. **制約の隔離**：gRPC-Web で使えない呼び出し形をビューア向け proto に混ぜると、生成コードやプロキシ設定の段階で事故りやすい。「ビューア向けは unary＋server-streaming だけ」を型で保証する
2. **権限の分離**：ブラウザに渡るのは購読と自己報告だけに絞り、連続制御の強い口（双方向ストリーム）はネイティブ側だけに置く。トークンの権限分離（§6.2）とも対応する
3. **中継の一元化**：コントローラの書き込みはサーバが正本へ反映し、ビューア向け server-stream へ流す。ビューアはコントローラの存在を知らなくてよい

メッセージ型（`Params`、`StateSnapshot` 等）は両サービスで共有する（同一 package）。

### 3.2 サービス定義（proto 案）

```proto
syntax = "proto3";
package livemix.v1;

// ライブミックスの外部制御。状態の正本はサーバが保持する。

// ビューア（ブラウザ）向け：gRPC-Web で接続する。
// unary と server-streaming のみで構成し、双方向ストリームは定義しない。
service LiveMixViewer {
  // サーバ→ビューアの状態配信。接続直後にスナップショット1回、以後は変更のたびに送る
  rpc SubscribeState(SubscribeStateRequest) returns (stream StateEvent);
  // ビューア→サーバの報告（画面操作で変わったパラメーター／層モードの状態）
  rpc ReportParams(ReportParamsRequest) returns (Ack);
  rpc ReportPlayback(ReportPlaybackRequest) returns (Ack);
  // 接続維持（unary ハートビート）と、再接続直後などの一括取得
  rpc Heartbeat(HeartbeatRequest) returns (HeartbeatResponse);
  rpc GetState(GetStateRequest) returns (StateSnapshot);
}

// 演出コントローラ（ネイティブ）向け：通常の gRPC で接続する。
service LiveMixController {
  // 双方向ストリーム：パラメーター変更の連続送信と、状態変更の購読を1本で担う
  rpc Control(stream ControlRequest) returns (stream StateEvent);
  // 現在状態の一括取得（再接続時のスナップショット取得にも使う）
  rpc GetState(GetStateRequest) returns (StateSnapshot);
  // 離散操作（ストリームを張らないクライアント用）
  rpc TriggerGesture(TriggerGestureRequest) returns (TriggerGestureResponse);
  rpc SetEmotion(SetEmotionRequest) returns (StateSnapshot);
}

message Params {
  float base = 1;          // 0.0-1.0
  bool breath_on = 2;
  float breath = 3;        // 0.0-1.0
  float gesture = 4;       // 0.0-1.0
  string emotion = 5;      // "", happy, angry, sad, relaxed, surprised
  float emotion_w = 6;     // 0.0-1.0
}

message StateSnapshot {
  uint64 seq = 1;                    // 通し番号（単調増加）
  Params params = 2;
  bool layer_mode_on = 3;
  bool building = 4;
  string active_gesture = 5;        // "" = 再生中でない
  string gesture_phase = 6;         // idle / in / play / out
  string last_writer = 7;           // controller / rest / mcp / viewer
  int64 updated_at_unix_ms = 8;
}

// 部分更新：optional で「送られた項目だけ」を表す
message ParamsPatch {
  optional float base = 1;
  optional bool breath_on = 2;
  optional float breath = 3;
  optional float gesture = 4;
  optional string emotion = 5;
  optional float emotion_w = 6;
}

// 購読側へ流れるイベント（ビューア向け server-stream とコントローラ向け stream で共用）
message StateEvent {
  oneof payload {
    StateSnapshot state = 1;        // 状態が変わるたびに送る（差分配信）
    GestureFinished finished = 2;   // 仕草の再生が終わった通知
    ServerPing ping = 3;            // サーバ側の生存通知（server-stream の死活確認用）
    ErrorEvent error = 4;
  }
}

message SubscribeStateRequest {
  string session_id = 1;            // ビューアのセッション識別（再接続で同じ値を送る）
}

message ReportParamsRequest {
  ParamsPatch patch = 1;            // 画面操作で変わった項目だけ
  bool layer_mode_on = 2;
}
message ReportPlaybackRequest {
  string active_gesture = 1;        // "" = 再生中でない
  string gesture_phase = 2;         // idle / in / play / out
  bool building = 3;
}
message Ack { uint64 seq = 1; }     // 受理時点の状態通し番号

message ControlRequest {
  oneof payload {
    ParamsPatch set_params = 1;     // 連続送信の主用途。送った項目だけ更新
    TriggerGestureRequest trigger = 2;
    Ping ping = 3;                  // ハートビート
    ResyncRequest resync = 4;       // スナップショット再送要求
  }
}

message TriggerGestureRequest { string name = 1; }  // wave / nod / clap
message TriggerGestureResponse { bool accepted = 1; uint64 seq = 2; }
message SetEmotionRequest { string emotion = 1; float emotion_w = 2; }
message GestureFinished { string name = 1; }
message Ping { int64 client_time_unix_ms = 1; }
message Pong { int64 client_time_unix_ms = 1; int64 server_time_unix_ms = 2; }
message ServerPing { int64 server_time_unix_ms = 1; }
message ResyncRequest {}
message GetStateRequest {}
message HeartbeatRequest { string session_id = 1; int64 client_time_unix_ms = 2; }
message HeartbeatResponse { int64 server_time_unix_ms = 1; }
message ErrorEvent { string code = 1; string message = 2; }
```

注：コントローラ向け `Control` の応答ストリームにも `Pong` が要るため、実装では `StateEvent` に `Pong` を足すか、コントローラ専用の応答メッセージを分ける（proto 確定時に決める軽微な差分）。

### 3.3 ストリームの使い方

- **(a) サーバ→ビューアの配信（server-streaming）**：ビューアは `SubscribeState` を張りっぱなしにする。サーバは状態が変わるたびに `StateSnapshot` を送る（差分配信）。コントローラ・REST・MCP 経由の変更も、サーバが正本へ反映したうえでこのストリームへ流す（＝中継）。ビューアは受けたスナップショットを `MotionLayers.setParam` 等で反映する
- **(b) パラメーター変更の連続送信（コントローラ双方向ストリーム）**：コントローラは `ParamsPatch` を任意の頻度で送ってよい（想定上限 60/s 程度）。サーバは最新値だけを保持し、ビューア向け server-stream への配信は間引き可能（例：16ms 単位で最新値に集約）。強さのランプはビューア側の0.3秒ランプが担うので、送信側は目標値をそのまま送ればよい
  - 将来の高頻度制御の受け皿：視線（lookAt 方向）、口パク（口の開き量）、瞬きの抑制等は、同じ `Control` ストリームに `ParamsPatch` の拡張フィールドとして足す想定。ただし**ビューアへの最終区間は server-streaming 配信**になるため、頻度は配信の間引き（16ms 集約）に律速される。v1 では定義しないが、フィールド番号は追加専用に運用し、既存番号は再利用しない
- **(c) ビューア→サーバの通知（unary）**：ビューアは画面操作でパラメーターが変わったら `ReportParams`、仕草の開始・局面・終了や準備状態が変わったら `ReportPlayback` を unary で送る。頻度は人間の操作と仕草イベントに限られるため、unary で十分に捌ける
- **(d) 仕草の完了通知**：`GestureFinished` はビューアの `ReportPlayback` を源にサーバが生成し、購読中の全クライアント（ビューア向けストリームとコントローラ）へ流す。AI 側の「仕草が終わってから次を言う」等の演出同期はこれを使う

### 3.4 ハートビートと再接続時の同期

クライアント種別で方式が異なる（gRPC-Web に双方向がないため）：

- **コントローラ（双方向ストリーム）**：5秒間隔で `Ping`、サーバは即 `Pong`。15秒無応答で相手側は切断扱いにする
- **ビューア（gRPC-Web）**：ビューア→サーバは unary の `Heartbeat` を5秒間隔で送る。サーバ→ビューアの死活は server-stream 自体の継続と、ストリーム内の `ServerPing`（10秒間隔）で確認する。ストリームが切れたらビューアは自動再接続する
- 再接続時の手順（**スナップショット → 差分**、両種別共通の考え方）：
  1. ビューア：`SubscribeState` を張り直すと、サーバは**最初の1メッセージとして現在の `StateSnapshot` を丸ごと**送る（`seq` 付き）。以後は変更のたびの差分配信に戻る
  2. コントローラ：接続直後に `ResyncRequest` を送る（または `GetState` を先に叩く）とスナップショットが1回返る
  3. どちらの側も `seq` の連続性を見て、飛びがあればスナップショットを取り直す
- **ビューアが落ちても状態はサーバに残る**のがこの構成の利点。再接続したビューアはスナップショットで即座に正本へ追いつく

### 3.5 ポーズの配信（将来拡張、v1 対象外）

ビューアには現在のポーズを取り出す口（`samplePose()`：腰位置＋主要10骨のクォータニオン）が既にある。将来的に「モデルの今のポーズを外へ流す」用途（録画・解析・別レンダラへの同期）が要る場合、ポーズの発生源はビューアなので、gRPC-Web では client-streaming が使えず、**unary のバッチ送信（例：数フレーム分をまとめて定期送信）**か、頻度を落とした unary 連続送信でサーバへ上げる形になる。サーバから先（コントローラ側への購読）は server-streaming で問題ない。本書 v1 では定義だけ予告し、実装しない。

## 4. REST 設計

離散操作（1回叩いて終わる操作）用。ベースパスは `/api/v1`、JSON、認証は §6。

| メソッドとパス | 用途 |
|---|---|
| `GET /api/v1/state` | 現在状態の取得（`StateSnapshot` 相当の JSON） |
| `POST /api/v1/gestures/{name}` | 仕草の発火（`name` = wave / nod / clap） |
| `PUT /api/v1/params` | パラメーターの一括・部分設定 |
| `PUT /api/v1/emotion` | 感情とその強さの設定 |
| `POST /api/v1/layer-mode` | ライブミックスのオンオフ |

リクエスト／レスポンス例：

```http
POST /api/v1/gestures/wave
Authorization: Bearer <token>
```
```json
{ "accepted": true, "seq": 1042 }
```

```http
PUT /api/v1/emotion
Content-Type: application/json

{ "emotion": "happy", "emotionW": 0.8 }
```
```json
{
  "seq": 1043,
  "params": { "base": 1.0, "breathOn": true, "breath": 0.35,
              "gesture": 0.85, "emotion": "happy", "emotionW": 0.8 },
  "layerModeOn": true, "building": false,
  "activeGesture": "wave", "gesturePhase": "play",
  "lastWriter": "rest", "viewerConnected": true
}
```

```http
PUT /api/v1/params
{ "breath": 0.6, "breathOn": true }
```
→ レスポンスは上と同じ状態スナップショット形式（部分指定は送った項目だけ更新）。

エラー形式（全エンドポイント共通）：

```json
{ "error": { "code": "layer_mode_off", "message": "ライブミックスがオフです" } }
```

主なエラー：`400 invalid_param`（範囲外・enum 外）／`401 unauthorized`／`409 layer_mode_off`（オフ中の仕草発火）／`503 viewer_not_connected`（ビューア未接続で描画に届かない操作）。

REST の位置づけ：**連続送信には使わない**（強さのランプ等は gRPC の担当）。スクリプトや他ツールからの単発操作、疎通確認、デバッグの口として使う。

## 5. MCP 設計

### 5.1 ツール一覧案

AI（LLM）が自然言語の文脈から叩くための口。ツールは「演出の言葉」に寄せ、パラメーターの生値をむやみに触らせない粒度にする。

| ツール名 | 引数 | 戻り値 | 実体 |
|---|---|---|---|
| `trigger_gesture` | `name`: `wave` \| `nod` \| `clap` | `{ accepted, activeGesture }` | REST `POST /gestures/{name}` |
| `set_emotion` | `emotion`: `none` \| `happy` \| `angry` \| `sad` \| `relaxed` \| `surprised`、`strength`（0.0–1.0、省略時0.8） | 更新後の状態要約 | REST `PUT /emotion` |
| `set_breath` | `on`（bool）、`strength`（0.0–1.0、省略可） | 更新後の状態要約 | REST `PUT /params` の部分指定 |
| `set_base_strength` | `strength`（0.0–1.0） | 更新後の状態要約 | REST `PUT /params` |
| `set_layer_mode` | `on`（bool） | `{ layerModeOn }` | REST `POST /layer-mode` |
| `get_state` | なし | 状態スナップショット全体（§4 の JSON と同形） | REST `GET /state` |
| `wait_gesture_finished` | `timeout_sec`（省略時10） | `{ finished: bool, name }` | サーバ内部の完了通知を待つ（`GestureFinished` が源） |

設計上の注意：

- `set_emotion` の `none` はビューア内部の `""` に対応させる（LLM に空文字を扱わせない）
- 戻り値の状態要約は「いま何が起きているか」を LLM が次の一手を考えるのに足る範囲に絞る（seq 等の機械向け項目は含めない）
- ツールの説明文（description）には用途のほか「仕草は約2–4秒で終わる」「感情は仕草と独立に重なる」等の**時間感覚と重なりの仕様**を書く。LLM の演出判断はこの説明文が頼りになる

### 5.2 REST と MCP の役割分担

- **正は REST（＝サーバの内部 API）** とする。MCP サーバは独立実装にせず、**サーバの REST を叩く薄いアダプタ**として実装する。これにより「状態の正本はサーバ」「検証は REST で完結」「MCP は言い換え層だけ」という単純な構造を保つ
- MCP を正にして REST を従にすると、デバッグやスクリプト連携の口が LLM 前提の粒度に引っ張られるため採らない
- ただし「どちらを正にするか」はユーザーの運用意向で変わりうるため、§8 の未決事項にも挙げる

## 6. セキュリティ・運用

### 6.1 公開範囲（前提）

- 公開範囲は **ローカルネットワーク内／Tailscale 内に限定**する。インターネットへの直接公開は v1 の対象外（やる場合は別途、TLS＋認証強化の設計が要る）
- サーバの待ち受けは既定で `127.0.0.1` または Tailscale インターフェースのみにバインドし、`0.0.0.0` 全開を既定にしない
- ビューアのページ（https 配信）からサーバへ接続するため、**混合コンテンツ（https ページから http へ接続）にならない経路**が要る。Tailscale の HTTPS 証明書（`tailscale serve` 等）でサーバ側を https 化するのが本命。方式の確定は §8

### 6.2 認証

- REST / MCP / gRPC / gRPC-Web の全経路に **共有トークン（Bearer）** を必須とする。トークンは環境変数で渡し、コードやドキュメントに直書きしない
- gRPC／gRPC-Web では `Authorization` メタデータ（ヘッダ）で送る。ブラウザの gRPC-Web クライアントはメタデータヘッダを設定できるため、URL クエリにトークンを載せる必要はない（URL はログに残りやすいので避ける）
- gRPC-Web の CORS 設定では、許可オリジン（ビューアの配信オリジン）を明示し、`Authorization` ヘッダと gRPC-Web の content-type を許可する。オリジンのワイルドカード許可はしない
- トークンは「操作用」と「状態取得のみ（読み取り専用）」の2種を分けられるようにしておく（§3.1 のサービス分離と対応：ビューア向けは購読＋自己報告の権限に絞る。v1 は操作用1種でも可、§8）

### 6.3 配置場所の選択肢

| 案 | 内容 | pros | cons |
|---|---|---|---|
| A. この VM 上 | サーバを Muse の VM で常駐 | 構築が速い。ビューアの配信元と同じ環境で疎通が単純 | VM は再起動・差し替えがありうる（常駐物の置き場所としては不安定）。配信本番の常時運用には弱い |
| B. ユーザーの自宅マシン（Mac） | 配信に使うマシン上で常駐 | 配信環境と同居でき、遅延が最小。常駐先として安定 | Mac 側に常駐プロセスの設置・自動起動の設定が要る。Muse から Mac へのスクリプト実行は現状の取り決め範囲外（設置は手順書＋ユーザー作業になる） |
| C. Tailscale 上の別ノード | 自宅内の常時起動マシン等 | A と B の中間。Tailscale ACL で到達範囲を絞れる | 対象マシンの用意と管理が増える |

推奨：**試作・検証は A、本運用は B**（配信マシン同居）。ただし最終決定はユーザー（§8）。

### 6.4 ログと障害時

- サーバは「いつ・誰（どの経路）が・何を変えたか」を最低限ログに残す（パラメーター連続送信は間引いて記録：最終値と頻度のみ）
- ビューア未接続の間もサーバは状態を保持し続け、REST/gRPC の書き込みは受理する（描画反映は再接続時のスナップショット同期で追いつく）。ただし仕草発火は §4 のとおり `viewer_not_connected` を返す（「発火したつもりで誰も見ていない」を防ぐ）

## 7. 実装フェーズ分け

### フェーズ1：最小構成（サーバ＋REST＋ビューアの gRPC-Web アダプタ）

- サーバ（状態の正本保持、REST §4 の全エンドポイント、gRPC-Web で `LiveMixViewer` を提供）
- ビューア側：gRPC-Web クライアントのアダプタ追加（`SubscribeState` で受信→ `MotionLayers` 呼び出し、画面操作→ `ReportParams`／`ReportPlayback` で報告）
- 検収条件：
  - REST から `wave` を発火すると、ビューアで待機のまま手振りが重なって再生される
  - REST で感情 `happy`＋強さを変えると表情が追随する
  - ビューア画面でスライダーを動かすと `GET /state` の値が一致する（双方向の一致）
  - ビューアを再読み込みしても、サーバ保持の状態に自動で追いつく（server-stream 冒頭のスナップショットで確認）

### フェーズ2：gRPC ストリーム（コントローラ向け双方向＋ビューア配信の本格化）

- §3 の `LiveMixController.Control` 双方向ストリーム、ハートビート、再接続同期。サーバ内の「正本→ビューア向け server-stream への中継」を含む
- 検収条件：
  - コントローラからパラメーターを 30/s で連続送信しても、ビューアのポーズが跳ばず滑らかに追随する
  - ストリームを切断→再接続すると、スナップショット1回で状態が一致し、以後は差分だけが流れる（`seq` の連続性で確認）。ビューア側の server-stream 再接続でも同じことが起きる
  - 仕草の `GestureFinished` がコントローラ側で受信できる

### フェーズ3：MCP

- §5 のツール群を、REST アダプタとして実装
- 検収条件：
  - LLM からの「手を振って、嬉しそうにして」という指示が `trigger_gesture`＋`set_emotion` に落ちて実際に再生される
  - `get_state` の戻りだけで LLM が現在の状態（再生中の仕草・感情）を正しく言い当てられる

### フェーズ外（将来）

- ポーズ配信（§3.5）、複数ビューアの同時制御、視線・口パクの高頻度パラメーター追加、インターネット公開

## 8. 未決事項（ユーザーの判断が要る点）

1. **gRPC-Web のサーバ側方式**：(a) gRPC-Web 対応フレームワークでイン・プロセス実装（言語・フレームワークに依存：例 Go の grpcweb ラッパ、ASP.NET Core の GrpcWeb ミドルウェア、Rust の tonic-web、Connect 等）か、(b) ネイティブ gRPC サーバ＋Envoy 等の gRPC-Web プロキシを前に置くか。前者は構成が単純、後者はサーバ本体を純 gRPC に保てるが部品が増える。サーバの実装言語の選定とセットで決める
2. **ビューアからサーバへの到達経路と HTTPS 化**：ビューアのページは https 配信のため、サーバも https で到達できる必要がある。Tailscale の証明書（`tailscale serve`）を使うか、配置場所と合わせて決める
3. **配置場所**：試作はこの VM、本運用は自宅 Mac（§6.3 の推奨）でよいか。それとも最初から Mac 前提にするか
4. **REST / MCP のどちらを正にするか**：本書は「REST を正、MCP はそのアダプタ」を推奨とした。AI 連携が主目的なら MCP 正寄りの構成もありうる
5. **gRPC コントローラの想定**：双方向ストリームの口は誰が使う想定か（自作の演出プログラム／配信ソフトのプラグイン／その他）。想定クライアントの言語・環境で proto の生成先が変わる
6. **制御対象ビューアの数**：v1 は1つ前提とした。単独ビューアと統合ビューアを同時に同じ状態で動かす需要があるか
7. **トークン管理の粒度**：操作用1種で始めてよいか、最初から読み取り専用（ビューア向け購読用）と分けるか
8. **将来パラメーターの優先順位**：視線・口パク・瞬きのどれを先に gRPC の連続制御へ足すか（AITuber 本体の会話ループとの接続順序に依存）

### 決着（2026-12-02、実装完了に伴う確定）

- 項目1（gRPC-Web のサーバ側方式）：**自前実装で確定**（gRPC-Web プロキシは置かない。サーバは Python+grpcio、HTTP 側で REST と gRPC-Web を自前実装）
- 項目2（到達経路と HTTPS 化）：**未決のまま残す**（ホスト版ビューアからの到達経路＝HTTPS／Tailscale は別件として扱う）
- 項目3（配置場所）：**VM で確定**（ユーザー決定 2026-12-02）
- 項目4（REST / MCP）：**REST を正、MCP は薄いアダプタで確定**（MCP アダプタは実装済み。ただし実クライアントでの接続確認は未実施）
- 項目5（gRPC コントローラの想定）：検証クライアントは **Python／Node** とする
- 項目6（制御対象ビューアの数）：**単独ビューア単体を前提**で確定（複数同時制御は v1 対象外のまま）
- 項目7（トークン管理の粒度）：**単一共有トークン（v1）で確定**（読み取り専用の分離は将来課題）
- 項目8（将来パラメーターの優先順位）：**未決のまま残す**
