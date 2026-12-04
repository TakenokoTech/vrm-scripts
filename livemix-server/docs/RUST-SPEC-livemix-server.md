# Rust 化仕様書：ライブミックス外部制御サーバ

作成：2026-12-04  
対象：`~/workspace/aituber/motion-line/server/` の現行 Python 実装  
成果物保存先：本書と同じ `motion-line` 配下。Rust 実装の配置は §2 を参照  
発注区分：**振る舞いの移植**。機能追加、仕様変更、プロトコル改良は本発注の対象ではない。

## 0. 正解と分担

### 0.1 正解（オラクル）

以下を正解とする。

1. 現行 Python 実装の観測可能な振る舞い
2. 既存受け入れテスト
   - `server/test_api.py`：22 件
   - `server/verify_browser.mjs`：15 件
3. `server/livemix.proto`
4. 設計書 `docs/EXTERNAL-CONTROL-SPEC.md`（v2＋§8 決着）

優先順位は上記の順とする。設計書と現行実装が食い違う場合は、現行実装の振る舞いを優先する。現行実装でも判断できない点は、受注側が推測で決めず、§20 の質問事項として発注側へ確認すること。質問への回答前に仮決めした場合は、その旨と影響範囲を納品報告に明記すること。

### 0.2 受注側の担当範囲

- 現行 Python サーバと MCP アダプタを Rust へ移植する。
- 既存テストを**無改造**で実行し、全件通過させる。
- 起動・停止方法、環境変数、ポート、ファイル配置の互換性を保つ。
- 実装差分、未解決事項、性能測定結果を報告する。

ビューア本体、検証用ビューアの JavaScript、モデル・モーション資産は変更しない。

### 0.3 用語

- **状態**：サーバが保持するパラメーター、レイヤーモード、準備状態、仕草再生状態。
- **スナップショット**：ある時点の状態全体。proto の `StateSnapshot`、REST では §11 の JSON 形式。
- **差分イベント**：本仕様では「差分値」ではなく、状態変更後に配信される**完全なスナップショット**を指す。現行実装はフィールド単位の差分オブジェクトを送らない。
- **購読者**：`SubscribeState` または `Control` の応答ストリームを開いているクライアント。
- **ビューア接続数**：ネイティブ gRPC と gRPC-Web を合わせた、開いている `SubscribeState` ストリーム数。

---

## 1. 目的と完成形

現行サーバは、ライブミックスの状態を単一の正本として保持し、次の経路から同じ状態を操作・購読できるようにしている。

- ブラウザ／ビューア：gRPC-Web
- ネイティブの演出コントローラ：通常の gRPC
- スクリプト・AI：REST
- LLM：REST を叩く薄い MCP アダプタ

Rust 化後も、クライアントからは言語の違いが見えないこと。Python プロセスや Python ランタイムをサーバ実行時に必要としないこと。成果物は VM 上で動く**単一バイナリ**とする。

---

## 2. 成果物と配置

### 2.1 必須成果物

`server/` 配下に、少なくとも次を納品する。

| 成果物 | 要件 |
|---|---|
| Rust ソース一式 | `server/rust/` に置く。`Cargo.toml` と `Cargo.lock` を含める |
| 実行バイナリ | `server/livemix-server`。単一バイナリでサーバ本体と MCP アダプタの両モードを持つ |
| 起動スクリプト | 既存 `server/start.sh` を Rust バイナリ起動へ更新する |
| 停止スクリプト | 既存 `server/stop.sh` の使い勝手を維持する |
| Rust 版 README | ビルド、起動、停止、設定、テスト、構成を `server/README.md` に反映する。現行 Python 実装が正解である旨も残す |
| 納品報告 | 変更ファイル、テスト結果、性能比較、未解決事項、現行実装との意図的差分（原則ゼロ）を記載する |

実行バイナリの起動モード：

```text
livemix-server                 # サーバ本体（引数なし）
livemix-server mcp-adapter     # MCP アダプタ（stdio）
```

その他の補助サブコマンドは、既存の運用方法を壊さない範囲で追加してよい。

### 2.2 残すファイル

次は削除・改変しない。

- `server/livemix.proto`
- `server/test_api.py`
- `server/verify_browser.mjs`
- `server/webtest/` 配下の検証用ビューア、JavaScript、モデル・モーション資産
- `server/app/gen/` 配下の Python 用生成スタブ

`test_api.py` は Python 製テストクライアントであり、`app/gen/` を import する。Rust 化後もテストを無改造で動かすため、この依存を壊してはならない。Python 実装本体 `server/app/*.py` と `server/mcp_adapter.py` は参照用に残してよいが、納品後の通常起動で Python サーバや Python MCP アダプタを起動してはならない。

### 2.3 ビルド

- Rust stable で `cargo build --release` によりビルドできること。
- `Cargo.lock` を固定し、再現可能なビルドにすること。
- ビルド時にネットワークから proto やテスト資産を取得する設計にしないこと。依存クレートの取得は通常の Cargo の範囲でよい。
- 納品バイナリは対象 VM の Linux 環境で直接実行できること。

---

## 3. 技術選定

推奨構成：

| 領域 | 推奨 | 備考 |
|---|---|---|
| 非同期ランタイム | Tokio | gRPC、HTTP、状態管理を同一プロセスで扱う |
| ネイティブ gRPC | tonic / prost | `livemix.proto` から生成する |
| gRPC-Web | tonic-web | Envoy 等の外部プロキシを使わない |
| REST／静的配信 | axum | gRPC-Web と同じ HTTP ポート 18080 で提供する |
| JSON | serde / serde_json | フィールド名と型は §11 に従う |
| ログ | tracing 等 | トークンを出力しない |

上記は推奨であり、§4〜§15 の振る舞いと §17 の受け入れ条件を満たすなら代替ライブラリを使ってよい。ただし次は必須とする。

- 外部プロキシ、外部 DB、Redis 等の別プロセスを必須にしない。
- gRPC、gRPC-Web、REST、MCP が同一の状態ストアを共有する。
- 状態変更と購読者への投入順序が競合しないよう、状態変更を直列化する。
- パラメーター値は API 境界で proto の `float`（IEEE 754 binary32）として扱う。

---

## 4. 起動、設定、配置

### 4.1 ポートと bind

既定値は現行実装どおりとする。

| 用途 | 既定 | 設定 |
|---|---|---|
| ネイティブ gRPC | TCP 50051 | `LIVEMIX_GRPC_PORT` |
| HTTP（REST＋gRPC-Web＋検証用配信） | TCP 18080 | `LIVEMIX_HTTP_PORT` |
| bind ホスト | `127.0.0.1` | `LIVEMIX_HOST` |

既定のループバック運用では、次を必須とする。

- HTTP は `127.0.0.1:18080` で待ち受ける。
- ネイティブ gRPC は `127.0.0.1:50051` と `[::1]:50051` の**両方**で待ち受ける。

これは VM の環境事実に基づく。現行環境では、grpcio クライアントから IPv4 ループバック `127.0.0.1:50051` への接続がランタイムのネットワーク層で届かず、既存テストは `[::1]:50051` を使う。HTTP の IPv4 ループバックには問題がない。Rust 側でも、テストクライアントを変更せずに済むよう、gRPC の二重 bind を維持すること。

`LIVEMIX_HOST` にループバック以外を指定した場合の扱いは現行実装と大きく変えない。ただし既定を `0.0.0.0` に変更してはならない。

### 4.2 トークン

- 環境変数 `LIVEMIX_TOKEN` が空でない場合はそれを使う。前後の空白は取り除く。
- 環境変数がない場合は、サーバルート（`start.sh` と実行バイナリのあるディレクトリ）の `token.txt` を読み、前後の空白を取り除く。
- どちらもない場合は起動を失敗させ、理由を表示する。
- `start.sh` は `token.txt` がない場合に限り、32 バイト相当以上の暗号論的乱数から URL-safe なトークンを生成し、ファイル権限を `600` にする。既存ファイルは上書きしない。
- トークン値そのものをログ、README、納品報告、テスト結果へ書かない。

### 4.3 起動・停止スクリプト

`start.sh` は次を満たす。

1. スクリプトのあるディレクトリへ移動する。
2. 必要なら `token.txt` を生成する。
3. `server.pid` のプロセスが生存していれば二重起動しない。
4. Rust バイナリをバックグラウンドで起動し、標準出力・標準エラーを `logs/server.log` へ追記する。
5. PID を `server.pid` に書く。

`stop.sh` は PID のプロセスへ通常の `kill`（SIGTERM）を送り、`server.pid` を削除する。

サーバ本体は SIGTERM／SIGINT で graceful shutdown する。HTTP の停止、gRPC の停止、購読ストリームの終了を行う。gRPC の停止猶予は現行実装と同程度（2 秒）を目安とする。

### 4.4 永続化

状態は**メモリ内のみ**とする。DB やファイルへ状態を保存しない。

- サーバ再起動後は §6 の初期状態へ戻る。
- `seq` も 0 から始まる。
- トークンだけは `token.txt` により再起動をまたぐ。

---

## 5. プロトコル定義

### 5.1 proto の固定

`server/livemix.proto` を正本とし、次を変更しない。

- package：`livemix.v1`
- サービス名、RPC 名
- メッセージ名、フィールド名、フィールド番号、型
- `ParamsPatch` の proto3 optional による presence
- `StateEvent` の oneof 構成。特に `Pong` はフィールド 5

Rust の生成コードはこの proto から生成する。互換性のためだけにフィールドを追加・再利用・変更してはならない。

### 5.2 サービス

#### LiveMixViewer

対象：ブラウザ／ビューア。gRPC-Web とネイティブ gRPC の両方で同じサービスロジックを提供する。現行テストはネイティブ gRPC からも `LiveMixViewer` を使うため、ネイティブ側にも登録すること。

| RPC | 形式 | 用途 |
|---|---|---|
| `SubscribeState` | server-streaming | 初回スナップショットと以後
...[truncated 33905 chars]の状態イベント配信 |
| `ReportParams` | unary | ビューア画面操作の報告 |
| `ReportPlayback` | unary | 仕草再生状態・準備状態の報告 |
| `Heartbeat` | unary | ビューアからの生存通知への応答 |
| `GetState` | unary | 現在のスナップショット取得 |

`LiveMixViewer` には client-streaming と双方向ストリームを追加しない。

#### LiveMixController

対象：ネイティブの演出コントローラ。

| RPC | 形式 | 用途 |
|---|---|---|
| `Control` | bidirectional streaming | パラメーター連続送信、仕草発火、Ping、Resync、状態購読 |
| `GetState` | unary | 現在のスナップショット取得 |
| `TriggerGesture` | unary | 仕草の発火 |
| `SetEmotion` | unary | 感情と強さの設定。戻り値は更新後のスナップショット |

---

## 6. 状態モデル

### 6.1 初期状態

サーバ起動直後は次とする。

| 項目 | 初期値 |
|---|---:|
| `seq` | 0 |
| `base` | 1.0 |
| `breathOn` | true |
| `breath` | 0.35 |
| `gesture` | 0.85 |
| `emotion` | `""` |
| `emotionW` | 0.8 |
| `layerModeOn` | false |
| `building` | false |
| `activeGesture` | なし |
| `gesturePhase` | `idle` |
| `lastWriter` | `server` |
| `updatedAt` | StateStore 生成時刻（Unix ミリ秒） |

### 6.2 パラメーター

| JSON 名 | proto 名 | 型 | 範囲・検証 | 既定値 |
|---|---|---|---|---:|
| `base` | `base` | float | 0.0〜1.0 へクランプ | 1.0 |
| `breathOn` | `breath_on` | bool | 真偽値のみ | true |
| `breath` | `breath` | float | 0.0〜1.0 へクランプ | 0.35 |
| `gesture` | `gesture` | float | 0.0〜1.0 へクランプ | 0.85 |
| `emotion` | `emotion` | string enum | 下記参照 | `""` |
| `emotionW` | `emotion_w` | float | 0.0〜1.0 へクランプ | 0.8 |

`emotion` の許容値：

- `""`（なし）
- `happy`
- `angry`
- `sad`
- `relaxed`
- `surprised`
- `none`（入力時のみ受け付け、`""` へ正規化する）

enum 外は黙って無視せず、エラーにする。

### 6.3 再生状態

- `activeGesture` は `wave`、`nod`、`clap` のいずれか、またはなし。
- proto ではなしを空文字列で表す。
- REST JSON ではなしを `null` で表す。
- `gesturePhase` は通常 `idle`、`in`、`play`、`out` を使う。サーバは `ReportPlayback` で受けた phase 文字列を原則として検証せず保持する。ただし空の `activeGesture` を報告された場合は `idle` へ戻す。
- `building` はビューアからの `ReportPlayback` だけで更新する。レイヤーモードのサーバ側操作では変更しない。
- `viewerConnected` は proto の `StateSnapshot` には含まれず、REST JSON でのみ返す。開いている `SubscribeState` が 1 本以上ある場合に true。

### 6.4 REST JSON のスナップショット形式

`GET /api/v1/state`、`PUT /api/v1/params`、`PUT /api/v1/emotion` は次の形を返す。

```json
{
  "seq": 12,
  "params": {
    "base": 1.0,
    "breathOn": true,
    "breath": 0.35,
    "gesture": 0.85,
    "emotion": "happy",
    "emotionW": 0.8
  },
  "layerModeOn": true,
  "building": false,
  "activeGesture": "wave",
  "gesturePhase": "play",
  "lastWriter": "rest",
  "viewerConnected": true,
  "updatedAt": 1764672000000
}
```

フィールド名、真偽値、数値、`activeGesture: null` の表現を変えない。

---

## 7. 検証、クランプ、状態変更

### 7.1 数値の検証とクランプ

float パラメーターは次に従う。

- 有限の数値は `min(1.0, max(0.0, value))` でクランプする。
- `+Infinity` は 1.0、`-Infinity` は 0.0 へクランプする。
- NaN は `invalid_param` とする。
- proto の float として受けた値も同じ扱いとする。
- REST の JSON 数値以外の扱いは §20 Q2 の確認対象。テストで使う JSON 数値については上記を確定仕様とする。

`breathOn` と REST の `on` は真偽値以外を受け付けない。

### 7.2 パッチの presence

- proto の `ParamsPatch` は、フィールドが存在する場合だけ更新する。値が 0、false、空文字列でも、presence があれば更新対象である。
- presence のない proto パッチは空パッチとして扱う。
- REST の `PUT /api/v1/params` は、JSON オブジェクトにキーが存在する場合だけ更新する。
- REST の未知キーは `invalid_param` とする。
- gRPC の `SetEmotionRequest.emotion_w` は optional ではない。ワイヤ上に値がない場合は proto の既定値 0.0 として扱い、感情と同時に `emotionW=0.0` を設定する。REST の `PUT /api/v1/emotion` で `emotionW` キーがない場合は、既存の `emotionW` を変更しない。この非対称性は現行 proto と実装の仕様であり、勝手に揃えない。

### 7.3 検証順序

#### REST の仕草発火

1. トークン認証
2. 仕草名の検証
3. `layerModeOn` の検証
4. ビューア接続の検証

したがって、レイヤーオフとビューア未接続が同時に起きている場合は `layer_mode_off` を返す。未知の仕草は状態条件より先に 400 とする。

#### REST のその他

- `PUT` は認証をルート判定より先に行う。未認証の未知 PUT は 401、認証済みの未知 PUT は 404 とする。
- `PUT /api/v1/params` は JSON の構文とオブジェクト型を確認してから、キーを検証する。
- `PUT /api/v1/emotion` は `emotion` キーの存在、enum、必要に応じて `emotionW` の順に検証する。
- `POST /api/v1/layer-mode` は認証後に JSON を読み、`on` が真偽値であることを確認する。

#### gRPC

- 全 RPC でメタデータ認証をハンドラより先に行う。
- `Control` ストリーム開始後の業務エラーは、ストリームを切らず `StateEvent.error` として返す。
- unary の業務エラーは gRPC ステータスとして返す。

### 7.4 seq と変更イベント

状態変更は単一のストアで直列化し、変更ごとに次を原子的に行う。

1. `seq` をちょうど 1 増やす。
2. `lastWriter` を書き込み元へ更新する。
3. `updatedAt` を現在時刻の Unix ミリ秒へ更新する。
4. 変更後の完全なスナップショットを作る。
5. そのスナップショットを含む `StateEvent.state` を、登録済みの全購読者へ順序を保って投入する。

操作別の扱い：

| 操作 | 成功時の seq | 備考 |
|---|---:|---|
| REST のパラメーター一括／部分設定 | +1 | 空オブジェクト、同じ値でも +1 |
| gRPC の空でない `ParamsPatch` | +1 | 値が同じでも +1 |
| gRPC の空 `ParamsPatch` | +0 | イベントも送らない |
| レイヤーモード設定 | +1 | 現在と同じ on/off でも +1 |
| 感情設定 | +1 | パラメーター設定として処理する |
| 仕草発火 | +1 | phase は `in`、開始時刻を記録する |
| `ReportParams` | 変更がある場合だけ +1 | パッチ適用後の値またはレイヤーモードが実際に変わった場合だけ |
| `ReportPlayback` | 常に +1 | 仕草終了時は状態イベントの後に完了イベントを追加する |
| ウォッチドッグの自動クリア | +1 | `lastWriter` は `server` |
| `GetState`、`Heartbeat`、`Ping`、`Resync` | +0 | 既存スナップショットを返すだけ |

状態イベントの間引き、複数変更の合体、最新値だけへの圧縮はしない。設計書にある「配信を間引ける」という記述より、現行実装の「変更ごとに完全なスナップショットを配信する」を優先する。

### 7.5 lastWriter

| 経路 | 値 |
|---|---|
| 初期状態、ウォッチドッグ | `server` |
| ネイティブ gRPC コントローラ | `controller` |
| REST | `rest` |
| REST で `X-Livemix-Writer: mcp` ヘッダが正確に付いた場合 | `mcp` |
| ビューア報告（gRPC／gRPC-Web） | `viewer` |

`X-Livemix-Writer` の値が `mcp` 以外の場合は `rest` とする。

### 7.6 競合規則

- パラメーターは last-write-wins とする。書き込みの優先順位は設けない。
- サーバ内のロックを取得した順を「最後」と定義する。
- 状態の読み取りは、変更途中の混合状態を返さない。
- 仕草再生中の新たな仕草発火はキューに入れず、即座に切り替える。元の仕草について `GestureFinished` は生成しない。新しい仕草の開始時刻でウォッチドッグの起点を更新する。
- レイヤーオフ中もパラメーターと感情の書き込みは受理して保持する。
- レイヤーオフ中の仕草発火はエラーとし、状態を変更しない。
- ビューア未接続時もパラメーターと感情の書き込みは受理する。仕草発火だけを `viewer_not_connected` とする。

---

## 8. 購読、ストリーム、切断

### 8.1 購読キュー

- 購読ごとに最大 512 件の FIFO キューを持つ。
- 状態変更時の全体配信では、満杯の購読キューへはそのイベントを投入せず、警告ログを出す。他の購読者への配信は止めない。切断や再送要求は行わない。
- `Control` 専用の `Pong`、Resync 応答、Error は全体配信用キューとは扱いを分け、そのストリームの FIFO へ順序どおり入れる。現行実装ではブロッキング投入であるため、Rust でも「全体配信の都合で黙って捨てる」扱いにしない。
- 購読解除後にイベントを送らない。
- 後から接続した購読者へ、過去の `GestureFinished` を再生しない。

### 8.2 SubscribeState

ネイティブ gRPC と gRPC-Web で同じ意味論とする。

1. 認証する。
2. 購読を登録する。
3. ビューア接続数を 1 増やす。
4. 最初のメッセージとして現在の完全なスナップショットを送る。
5. 以後、状態変更イベントと `GestureFinished` を順序どおり送る。
6. ストリーム開始から 10 秒周期で `StateEvent.ping`（`ServerPing`）を送る。状態イベントがある周期でも Ping は省略しない。Ping は seq を変えない。
7. 切断、キャンセル、書き込み失敗を検知したら、購読解除とビューア接続数の減算をちょうど 1 回だけ行う。

`session_id` は受け取ってログに使ってよいが、重複排除、再接続判定、認証には使わない。同じ `session_id` の複数ストリームも、それぞれ別のビューア接続として数える。

購読登録後にスナップショット取得までの間へ変更が割り込んでも、初回スナップショットを最初のネットワークメッセージにする。登録済みキューに同じ seq のイベントが入っていた場合は、そのまま後続として送ってよい。二重適用しても同じ状態になるため、クライアント側の冪等な適用を前提とする。

### 8.3 Control

1. 認証する。
2. 購読を登録する。
3. 応答ストリームの最初のメッセージとして現在のスナップショットを送る。
4. リクエスト処理と応答送信を並行して行う。
5. 全体配信イベントに加え、このストリーム宛ての Pong、Resync 応答、Error を同じ FIFO 順で送る。

リクエスト別の処理：

| `ControlRequest` | 処理 |
|---|---|
| `set_params` | `controller` としてパッチを適用する。成功時は全体配信の状態イベントが応答にも流れる |
| `trigger` | `controller` として仕草を発火する。成功時は全体配信の状態イベントが応答にも流れる |
| `ping` | 受け取った `client_time_unix_ms` を保持し、現在時刻を入れた `Pong` をこのストリームだけへ返す |
| `resync` | 現在のスナップショットをこのストリームだけへ返す |
| oneof 未設定 | 何もしない |

`Control` の業務エラーはストリームを終了せず、`StateEvent.error` に現行のエラーコード文字列とメッセージを入れて返す。対象は `invalid_param`、`layer_mode_off`、`viewer_not_connected`。

クライアントが送信を半閉じした場合、またはストリームが切断した場合は、リクエスト処理を終え、購読を解除して応答ストリームを閉じる。サーバは Ping の受信間隔による独自の切断判定を行わない。

### 8.4 ハートビート

- ビューアの `Heartbeat` は unary で、現在のサーバ時刻だけを返す。状態、seq、ビューア接続数は変更しない。
- コントローラの `Ping` は `Control` 内でのみ扱う。
- サーバからビューアへの死活確認は `SubscribeState` 上の `ServerPing` とストリーム自体の継続で表す。
- ハートビートが途絶えたことだけを理由に、開いている `SubscribeState` をサーバ側で切ってはならない。

### 8.5 仕草の完了とウォッチドッグ

仕草完了イベントの発生源は次の 2 つだけとする。

1. ビューアが `ReportPlayback` で空の `active_gesture` を報告し、それまで再生中の仕草があった場合
2. ウォッチドッグがタイムアウトした場合

完了時は、状態スナップショットを先に全体配信し、その後に `GestureFinished` を全体配信する。

ウォッチドッグ：

- 2 秒周期で確認する。
- 仕草開始から**30 秒を超えて**残っている場合に自動クリアする。
- 自動クリア時は `activeGesture` をなし、`gesturePhase` を `idle` にし、seq を +1、`lastWriter` を `server` とする。
- その後、`GestureFinished` を配信する。
- サーバ自身はクリップ長から仕草を終了させない。通常の終了はビューア報告による。

---

## 9. ネイティブ gRPC の振る舞い

### 9.1 共通

- ポート 50051 で `LiveMixViewer` と `LiveMixController` の両方を提供する。
- 全 RPC に §14 の認証を適用する。
- 業務エラーのステータス対応は §12.3 を使う。
- `GetState` はどちらのサービスでも状態を変更しない。

### 9.2 Viewer

- `ReportParams`：proto パッチと `layer_mode_on` を §7.4 の規則で反映し、受理時点の seq を `Ack` で返す。検証エラーは unary エラーとする。
- `ReportPlayback`：再生状態を反映し、受理時点の seq を `Ack` で返す。
- `Heartbeat`：`server_time_unix_ms` のみ返す。
- `SubscribeState`：§8.2 に従う。

`ReportParams.layer_mode_on` は presence を持たない真偽値である。空パッチでも、この値が現在のレイヤーモードと異なれば状態変更として扱う。

### 9.3 Controller

- `TriggerGesture`：成功時は `accepted=true` と変更後の seq を返す。失敗時は unary エラーとする。
- `SetEmotion`：感情と `emotion_w` を検証・適用し、変更後の完全なスナップショットを返す。
- `Control`：§8.3 に従う。ストリーム内で発生した業務エラーを unary エラーと混同しない。

---

## 10. gRPC-Web の振る舞い

### 10.1 対象

- HTTP ポート 18080 で、`LiveMixViewer` の 5 RPC だけを提供する。
- パスは `/livemix.v1.LiveMixViewer/<Method>` とする。
- binary proto 形式（`application/grpc-web+proto`）を必須の互換対象とする。現行アダプタと既存テストはこの形式を使う。
- client-streaming と双方向ストリームは提供しない。`LiveMixController` を gRPC-Web へ公開しない。

### 10.2 フレーミング

- リクエストは gRPC-Web フレーム（1 バイトのフラグ、4 バイト big-endian 長、ペイロード）として解釈する。
- unary のリクエストでは最初のデータフレームだけを RPC リクエストとして使う。フレームがない場合は空のリクエストとして扱う。
- unary の成功応答は、データフレーム 1 件と、`grpc-status: 0` を含むトレーラフレーム 1 件とする。
- 業務エラー時はデータフレームを送らず、対応する grpc-status と URL エンコードした grpc-message を含むトレーラフレームだけを送る。
- 認証エラー時は §14.2 のとおり、HTTP ステータスではなく gRPC-Web トレーラで返す。
- `SubscribeState` では、各 `StateEvent` を個別のデータフレームとして送り続ける。通常のクライアント切断時に、成功トレーラを後付けする必要はない。

tonic-web 等の標準実装で転送エンコーディングやヘッダの細部が現行 Python 実装と異なること自体は許容する。ただし、既存アダプタと既存テストが無改造で動作し、認証エラー時に本文から `grpc-status: 16` を読み取れることは必須とする。

### 10.3 未知メソッド

現行実装では、gRPC-Web の未知メソッドは認証より先に HTTP 404（空ボディ）とする。既知メソッドの認証エラーとは扱いを分けること。

### 10.4 CORS

gRPC-Web の応答と OPTIONS 応答に、現行と同等の CORS 振る舞いを持たせる。

- `Origin` が `http://localhost` または `http://127.0.0.1` で始まる場合は、その Origin を `Access-Control-Allow-Origin` に反射し、`Vary: Origin` を付ける。
- それ以外の Origin には `Access-Control-Allow-Origin` を付けない。ワイルドカード許可はしない。
- `Access-Control-Allow-Headers`：`Authorization, Content-Type, X-Grpc-Web, X-User-Agent, X-Livemix-Writer`
- `Access-Control-Allow-Methods`：`GET, POST, PUT, OPTIONS`
- `Access-Control-Expose-Headers`：`Grpc-Status, Grpc-Message`
- OPTIONS は HTTP 204 とする。

REST の通常応答へ一律に CORS ヘッダを付ける現行挙動はない。変える場合は発注側へ確認すること。

---

## 11. REST API

### 11.1 共通

- ベースパス：`/api/v1`
- JSON の文字コードは UTF-8。
- 成功応答の `Content-Type` は `application/json; charset=utf-8`。
- `/healthz` 以外は Bearer トークン必須。
- リクエストボディを必要とするエンドポイントでは、JSON オブジェクト以外を `invalid_param` とする。構文エラーも同じ扱いとする。
- Content-Type の厳密な検証は現行実装の必須挙動としない。

### 11.2 エンドポイント

| メソッドとパス | 認証 | リクエスト | 成功応答 |
|---|---|---|---|
| `GET /healthz` | 不要 | なし | 200：`{"ok":true,"time":<Unix ms>}` |
| `GET /api/v1/state` | 必須 | なし | 200：スナップショット JSON |
| `POST /api/v1/gestures/{name}` | 必須 | ボディは読まない | 200：`{"accepted":true,"seq":<seq>}` |
| `PUT /api/v1/params` | 必須 | パラメーターの部分 JSON | 200：スナップショット JSON |
| `PUT /api/v1/emotion` | 必須 | `{"emotion": "...", "emotionW": 0.8}`。`emotionW` は省略可 | 200：スナップショット JSON |
| `POST /api/v1/layer-mode` | 必須 | `{"on": true}` | 200：`{"layerModeOn":true,"seq":<seq>}` |

補足：

- 仕草名は URL デコードしてから検証する。
- `POST /api/v1/gestures/{name}` のボディは、空でも不正な JSON でも結果に影響しない。現行実装はこのエンドポイントでボディを解析しない。
- `PUT /api/v1/params` の未知キーは 400 とする。
- `PUT /api/v1/emotion` の `emotion` がない場合は 400 とする。`emotionW` が `null` の場合は省略として扱う。
- `POST /api/v1/layer-mode` の `on` がない、または真偽値でない場合は 400 とする。

### 11.3 エラー形式

REST の業務エラーは次の JSON とする。

```json
{
  "error": {
    "code": "layer_mode_off",
    "message": "ライブミックスがオフです"
  }
}
```

認証エラーも同じ形とし、HTTP 401、コードは `unauthorized`、メッセージは `トークンが不正です` とする。

未知パスの認証済みリクエストは HTTP 404、コードは `not_found` とする。§7.3 の認証先行規則を優先する。

---

## 12. エラー対応表

### 12.1 業務エラー

| コード | REST HTTP | gRPC ステータス | grpc-status 数値 | 主な発生条件 |
|---|---:|---|---:|---|
| `invalid_param` | 400 | `INVALID_ARGUMENT` | 3 | NaN、enum 外、未知キー、未知の仕草、JSON 不正、型不正 |
| `unauthorized` | 401 | `UNAUTHENTICATED` | 16 | トークンなし、不一致 |
| `layer_mode_off` | 409 | `FAILED_PRECONDITION` | 9 | レイヤーオフ中の仕草発火 |
| `viewer_not_connected` | 503 | `UNAVAILABLE` | 14 | ビューア未接続時の仕草発火 |
| `not_found` | 404 | 原則として使わない | — | REST／gRPC-Web の未知パス |

### 12.2 代表メッセージ

次は現行実装の文言を維持する。

| 条件 | メッセージ |
|---|---|
| REST 認証エラー | `トークンが不正です` |
| gRPC／gRPC-Web 認証エラー | `invalid or missing token` |
| レイヤーオフ | `ライブミックスがオフです` |
| ビューア未接続 | `ビューアが接続していません` |
| JSON 構文エラー | `JSON の解析に失敗しました` |
| JSON がオブジェクトでない | `JSON オブジェクトが必要です` |

その他の検証メッセージも、現行実装の文言を不必要に変えない。受け入れ判定ではステータスとコードを必須とし、文言は現行との差分として報告する。

### 12.3 `Control` 内のエラー

`Control` では RPC 自体をエラー終了せず、`StateEvent.error.code` に `invalid_param`、`layer_mode_off`、`viewer_not_connected` のいずれかを入れ、`message` に業務メッセージを入れる。

---

## 13. MCP アダプタ

### 13.1 位置づけと起動

- MCP は正の API ではない。すべての実処理は REST を通す。
- Rust バイナリの `mcp-adapter` サブコマンドとして実装し、Python を実行時に使わない。
- 通信は stdio とし、1 行 1 JSON の JSON-RPC を読み書きする。
- 空行は無視する。JSON として読めない行は現行実装どおり黙って無視し、プロセスは継続する。
- 標準入力の EOF で終了する。
- REST のベース URL は環境変数 `LIVEMIX_BASE` で変更でき、既定は `http://127.0.0.1:18080` とする。
- REST 呼び出しには Bearer トークンと `X-Livemix-Writer: mcp` を常に付ける。REST 呼び出しのタイムアウトは 10 秒。
- トークンは `LIVEMIX_TOKEN` を優先し、なければサーバルートの `token.txt` を使う。MCP モード単体で起動された場合のサーバルート解決方法は、納品 README に明記する。少なくとも `start.sh` と同じサーバルートで使う場合は現行と同じファイルを参照すること。

### 13.2 JSON-RPC の振る舞い

対応メソッド：

| メソッド | 応答 |
|---|---|
| `initialize` | `protocolVersion` は現行固定値 `2024-11-05`、`capabilities: {"tools":{}}`、`serverInfo: {"name":"livemix-mcp-adapter","version":"0.1.0"}` を返す |
| `ping` | 空の result を返す |
| `tools/list` | §13.3 の 7 ツールを定義順に返す |
| `tools/call` | §13.4 の形式で返す |
| 未知メソッド（id あり） | JSON-RPC error `-32601`、メッセージ `method not found: <method>` |
| 未知メソッド（通知、id なし） | 応答しない |

`tools/call` の成功・失敗は JSON-RPC の result 内で表す。

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "result": {
    "content": [
      {"type": "text", "text": "{\"accepted\":true,\"activeGesture\":\"wave\"}"}
    ],
    "isError": false
  }
}
```

結果オブジェクトは JSON 文字列化して `content[0].text` に入れる。REST の失敗時は、原則として `{"error": <RESTのerrorオブジェクト>}` を結果オブジェクトとし、`isError: true` とする。

未知ツールは JSON-RPC エラーではなく、結果オブジェクトを `{"error":{"code":"unknown_tool","message":"<name>"}}` とし、`isError: true` とする。

### 13.3 ツール定義

ツール名、引数、説明文、inputSchema は現行 `mcp_adapter.py` の `TOOLS` 定義を正本として一致させる。説明文は LLM の判断に使われるため、要約して意味を変えてはならない。

| ツール | 必須引数 | 任意引数 | REST 実体 |
|---|---|---|---|
| `trigger_gesture` | `name`: `wave`／`nod`／`clap` | なし | `POST /api/v1/gestures/{name}` |
| `set_emotion` | `emotion`: `none`／`happy`／`angry`／`sad`／`relaxed`／`surprised` | `strength` 0.0〜1.0、既定 0.8 | `PUT /api/v1/emotion` |
| `set_breath` | `on`: bool | `strength` 0.0〜1.0 | `PUT /api/v1/params` |
| `set_base_strength` | `strength` 0.0〜1.0 | なし | `PUT /api/v1/params` で `base` を設定 |
| `set_layer_mode` | `on`: bool | なし | `POST /api/v1/layer-mode` |
| `get_state` | なし | なし | `GET /api/v1/state` |
| `wait_gesture_finished` | なし | `timeout_sec`、既定 10、スキーマ範囲 0〜60 | `GET /api/v1/state` をポーリング |

### 13.4 ツール別の戻り値

状態要約を使うツールでは、REST スナップショット全体ではなく、次の項目だけを返す。

- `layerModeOn`
- `params`
- `activeGesture`
- `gesturePhase`
- `viewerConnected`

個別規則：

- `trigger_gesture`：成功時は `{"accepted":true,"activeGesture":"<name>"}`。REST の seq は返さない。
- `set_emotion`：`emotion` と `strength` を REST の `emotion`／`emotionW` に対応させる。`strength` が省略されても、現行実装は 0.8 を REST へ送る。
- `set_breath`：`on` を `breathOn` とし、`strength` キーがある場合だけ `breath` を送る。
- `set_base_strength`：`strength` を `base` として送る。
- `set_layer_mode`：成功時は `{"layerModeOn": <bool>}` だけを返す。
- `get_state`：状態要約を返す。`seq`、`building`、`lastWriter`、`updatedAt` は返さない。

### 13.5 `wait_gesture_finished`

現行実装はイベント購読ではなく、REST の状態ポーリングで実装する。

1. 全体の締切を現在時刻＋`timeout_sec` とする。
2. 最初の出現待ちは、全体の締切と開始から 2 秒後のうち早い方までとする。
3. 出現待ちでは 0.25 秒間隔で状態を取得し、`activeGesture` があればその名前を記録する。
4. 仕草が現れたら、全体の締切まで 0.25 秒間隔で取得し、なしへ戻ったら `{"finished":true,"name":"<name>"}` を返す。
5. 締切まで再生が続く場合は `{"finished":false,"name":"<name>"}` を返す。
6. 出現待ちの間に仕草が現れなかった場合は、全体の締切を待たず `{"finished":true,"name":null}` を返す。

この「現れなければ最大 2 秒で finished とする」挙動は現行実装の仕様として維持する。

---

## 14. 認証とセキュリティ

### 14.1 認証が必要な経路

| 経路 | 認証 |
|---|---|
| ネイティブ gRPC の全 RPC | 必須 |
| gRPC-Web の全 RPC | 必須 |
| REST の `/api/v1/*` | 必須 |
| `GET /healthz` | 不要 |
| MCP の stdio 自体 | 追加認証なし。ただし内部 REST 呼び出しは必須 |
| 検証用静的配信と `/test/config.js` | 現行どおり認証なし。§15 と Q3 を参照 |

トークンは `Authorization: Bearer <token>` でのみ送る。URL クエリへ載せる方式を追加しない。

gRPC では `authorization` メタデータの完全一致で判定する。大文字小文字や余分な空白を独自に許容しない。

### 14.2 認証失敗の返し方

| 経路 | 返し方 |
|---|---|
| REST | HTTP 401、JSON `{"error":{"code":"unauthorized","message":"トークンが不正です"}}` |
| ネイティブ gRPC | ステータス `UNAUTHENTICATED`、詳細 `invalid or missing token` |
| gRPC-Web | HTTP 応答は gRPC-Web 形式とし、データフレームなし、トレーラの `grpc-status: 16` と URL エンコードした `grpc-message: invalid%20or%20missing%20token` |

トークンの不一致理由、期待値、受信値をログへ出さない。

### 14.3 公開範囲

- 既定でインターネットへ公開しない。
- 既定 bind はループバックとする。
- CORS は §10.4 の localhost 系 Origin に限る。
- ホスト版ビューアから到達させるための HTTPS／Tailscale 経路は本発注の対象外であり、そのために認証や bind を緩めない。

---

## 15. 検証用ビューアの静的配信

既存の `verify_browser.mjs` は、サーバ自身が配信する `/test/` を開く。テスト無改造を成立させるため、Rust サーバでも次を提供する。

| パス | 振る舞い |
|---|---|
| `GET /` | `/test/` へ 302 リダイレクト |
| `GET /test/` と `/test/<path>` | `server/webtest/` 配下のファイルを配信する |
| `GET /test/config.js` | 現在のトークンと gRPC-Web パスを含む JavaScript を動的生成する |

`/test/config.js` の内容は次の意味を保つ。

```js
window.LIVEMIX_CONFIG={"token":"<server token>","grpcWebPath":"/livemix.v1.LiveMixViewer"};
```

静的配信では次を守る。

- URL デコード後に webtest ルート外へ出るパスは配信しない。
- 存在しないファイルは HTTP 404 の `not_found` JSON とする。
- 拡張子から MIME type を決め、正しい Content-Length で返す。
- `webtest/` のファイル自体は変更しない。
- `/test/config.js` 以外の静的ファイルへトークンを埋め込まない。

この配信は現行のローカル検証互換機能である。本番バイナリで常時有効にするかは §20 Q3 の確認対象だが、受け入れ環境では有効でなければならない。

---

## 16. ログ、障害時、性能

### 16.1 ログ

最低限、次を時刻付きで記録する。

- サーバ起動時の待ち受けポート
- `SubscribeState` と `Control` の開始・終了
- 仕草の発火、完了、ウォッチドッグによる自動クリア
- 購読キュー満杯によるイベント脱落
- 業務エラーではない内部エラー

次は記録しない。

- トークン、Authorization ヘッダ
- 期待トークンとの比較結果の詳細

パラメーター連続送信を 1 件ごとに情報ログへ出す必要はない。現行同等以上とし、ログ量で処理を阻害しないこと。

### 16.2 障害時の原則

- 1 つの購読者の詰まりで、状態変更や他の購読者への配信を止めない。全体配信は §8.1 の脱落規則に従う。
- 1 つの REST／gRPC リクエストの業務エラーで、サーバ全体を終了しない。
- ビューア未接続でもサーバは状態を保持し、パラメーター書き込みを受け付ける。
- プロセス異常終了後の自動再起動や状態復旧は本発注の対象外。

### 16.3 性能

素材には現行 Python 実装の再利用可能な絶対性能値がないため、数値の合格ラインは設けない。代わりに次を必須とする。

- 現行比で体感的・運用的に劣化しないこと。
- Ping への Pong、状態変更へのイベント配信、REST 応答に人工的な遅延を入れない。
- `SubscribeState` の ServerPing は 10 秒周期、ウォッチドッグ確認は 2 秒周期という既定を守る。
- コントローラから 60 回／秒程度のパラメーター送信を受けても、変更を取りこぼしたり、イベント順序を入れ替えたりしない。現行どおり間引きはしない。
- アイドル時に短周期ポーリングで CPU を回し続けない。
- 納品報告に、同一 VM・同一条件で現行 Python 実装と Rust 実装を比べた簡易測定を含める。対象は少なくとも REST の状態取得／パラメーター更新と gRPC の状態取得とし、中央値と測定条件を示す。共有 VM の揺らぎを理由に絶対値だけで合否を決めないが、明らかな劣化がある場合は差し戻し対象とする。

---

## 17. 受け入れ条件

### 17.1 前提

- 既存テスト、proto、検証用ビューア資産を変更していないこと。
- 実行中のサーバプロセスが Rust バイナリであること。Python サーバを起動してテストを通すことは不合格とする。
- サーバはテストごとに新規起動し、初期状態から始める。
- テストが参照する `server/token.txt` は、起動中サーバと同じトークンであること。

### 17.2 必須テスト

次の 2 式を無改造で全通過させる。

#### API テスト（22 件）

```sh
cd ~/workspace/aituber/motion-line/server
./stop.sh
./start.sh
.venv/bin/python test_api.py
```

合格条件：

- 終了コード 0
- `verify/api-results.json` の 22 件すべてが `pass: true`
- 結果が **22/22 passed**

このテストには、少なくとも次が含まれる。

- ヘルスチェック
- REST のトークンなし／不正トークンの 401
- REST の部分更新、範囲外クランプ、感情設定、enum 外の 400
- レイヤーオフ中の仕草 409、ビューア未接続時の仕草 503、未知の仕草 400
- `X-Livemix-Writer: mcp` による `lastWriter` の記録
- ネイティブ gRPC のトークンなし `UNAUTHENTICATED`
- `Control` の初回スナップショット、Ping／Pong、SetParams のイベント反映
- `SubscribeState` の初回スナップショットと差分配信
- ビューア接続中の TriggerGesture と ReportPlayback

#### ブラウザテスト（15 件）

API テスト後にサーバを再起動し、初期状態から実行する。

```sh
cd ~/workspace/aituber/motion-line/server
./stop.sh
./start.sh
node verify_browser.mjs
```

合格条件：

- 終了コード 0
- `verify/browser-results.json` の 15 件すべてが `pass: true`
- 結果が **15/15 passed**

このテストには、少なくとも次が含まれる。

- ビューア接続とスナップショット受信
- モデルの読み込み
- REST によるレイヤーモード、呼吸、感情の変更が実ビューアへ反映されること
- REST で発火した wave がサーバ状態と実ポーズへ反映され、終了報告で状態が戻ること
- ビューア画面のスライダー操作が `GET /api/v1/state` と一致すること
- ビューア切断の検知
- 切断中の変更が、再接続時のスナップショットでビューアへ復帰すること
- 再接続後にレイヤーモードも復帰すること
- gRPC-Web のトークンなしが `grpc-status: 16` になること

### 17.3 MCP の追加確認

既存 2 式とは別に、少なくとも次を手動または自動で確認し、結果を納品報告へ含める。

1. `livemix-server mcp-adapter` を stdio で起動できる。
2. `initialize` が §13.2 の値を返す。
3. `tools/list` が 7 ツールを返す。
4. `get_state` が状態要約を返す。
5. `set_layer_mode`、`set_breath`、`set_emotion` のいずれかで、サーバの `lastWriter` が `mcp` になる。
6. 未知ツールが `isError: true` と `unknown_tool` を返す。

実 MCP クライアントからの接続確認は必須としない。現行実装でも未実施であり、本発注の合否には含めない。実施した場合はそのクライアント名と結果を報告する。

### 17.4 ビルドと運用の確認

- クリーンな状態から `cargo build --release` でビルドできる。
- `server/start.sh` で Rust バイナリが起動し、`/healthz` が応答する。
- `server/stop.sh` で停止できる。
- 再起動後に状態が初期値へ戻り、seq が 0 から始まる。
- gRPC は `[::1]:50051` から接続できる。
- 外部プロキシや追加の常駐プロセスなしで動作する。

### 17.5 納品報告

納品報告には次を含める。

- 変更・追加したファイルの一覧
- 使用した主要クレートと選定理由
- 2 式のテスト結果 JSON または全件通過の証跡
- MCP 追加確認の結果
- Python 実装との簡易性能比較
- 現行実装との差分一覧。差分がない場合は「観測可能な差分なし」と明記する
- §20 の質問事項について、発注側回答を受けたもの、未回答のまま仮決めしたもの、その影響

---

## 18. 対象外

次は本発注に含めない。

- ホスト版（muse.ai 上の）単独ビューアから VM サーバへ到達させる経路
- HTTPS 化、Tailscale 証明書、`tailscale serve` 等の設定
- インターネットへの公開
- systemd、hook、その他の自動起動・常駐化
- ビューア本体、検証用ビューア、gRPC-Web アダプタ JavaScript の変更
- モデル、モーション、テクスチャ等の資産変更
- 将来パラメーター（視線、口パク、瞬き等）の追加
- 複数ビューアの同時制御
- 状態の永続化、再起動後の状態復旧
- 読み取り専用トークンと操作用トークンの分離
- ポーズ配信（`samplePose` の外部ストリーミング）
- proto の互換性を損なう変更
- 既存テストの追加・改変による合格条件の調整

---

## 19. 実装上の注意

- 現行 Python 実装の内部構造をそのまま Rust へ写す必要はない。観測可能な振る舞いが正である。
- ただし、proto の presence、seq の増え方、検証順序、エラーコード、配信順序は内部都合として片付けず、本書どおり実装する。
- テストを通すためだけにテスト固有の名前、seq、パラメーター値をハードコードしない。
- 状態変更を REST、gRPC、gRPC-Web、MCP の各経路で別実装にせず、共通の検証・変更処理へ寄せる。
- ロックを保持したままネットワーク送信で無期限にブロックしない。§8.1 のキュー規則で処理する。
- 浮動小数点の JSON 表現は、テストが数値として比較できる範囲でよい。文字列として数値を返すことはしない。
- 日時 `updatedAt` と `updated_at_unix_ms` はサーバの壁時計による Unix ミリ秒とする。単調時計と混同しない。ウォッチドッグの経過時間判定には単調時計を使う。

---

## 20. 質問事項

次は現行コードから観測できるものの、仕様として固定すると影響が大きい、または外部仕様との整合で判断が要る点である。受注側は実装前に発注側へ確認すること。回答がない場合に仮決めしたときは、納品報告へ必ず残す。

### Q1. 混在パッチの原子性

現行 Python 実装の REST／`ReportParams` の検証は、項目を順に処理する途中でエラーになると、エラー前に処理した項目の内部値だけが先に変わり、seq の増加やイベント配信は行われない場合がある。これは利用者から見ると「400 が返ったのに、後続の状態取得で一部の値だけ変わっている」状態になり得る。

Rust でもこの非原子的な振る舞いを完全再現すべきか。それとも、検証をすべて通過した場合だけ変更する原子的な処理へ改め、現行との差分として承認すべきか。

### Q2. REST JSON の型変換の厳密さ

現行 Python 実装は `float()` 変換に依存するため、JSON 数値だけでなく、数値として読める文字列も float パラメーターとして受理し得る。また Python の JSON 解釈は標準 JSON 外の `NaN`／`Infinity` 表記も読み得る（NaN は最終的に検証エラー、Infinity はクランプ対象）。

Rust では通常の型付き JSON として、数値は JSON number、真偽値は JSON boolean のみを厳密に受ける形でよいか。現行互換として文字列数値や Python 拡張表記まで再現する必要があるか。

### Q3. 検証用ビューア配信の常時有効化

現行サーバは `/test/` と、トークンを返す `/test/config.js` を認証なしで常時提供する。これは同一マシン上の検証には必要だが、bind 範囲を将来広げる場合はトークン漏えいの経路になる。

納品バイナリでも現行どおり常時有効としてよいか。受け入れ時だけ環境変数等で有効化し、通常起動では無効にする形へ変更すべきか。少なくとも受け入れテスト実行時は有効でなければならない。

### Q4. MCP の protocolVersion の交渉方法

現行 MCP アダプタは、クライアントが `initialize` で送った `protocolVersion` を見ず、常に `2024-11-05` を返す。Rust でも固定応答を維持すべきか、対応可能な版をクライアント提示値に応じて返す交渉方式へ改めるべきか。現行の実 MCP クライアント接続確認は未実施である。

---

## 付録 A. 現行ファイル対応表

| 領域 | 現行ファイル |
|---|---|
| 設計 | `docs/EXTERNAL-CONTROL-SPEC.md` |
| proto | `server/livemix.proto` |
| 状態管理 | `server/app/core.py` |
| ネイティブ gRPC | `server/app/grpc_server.py` |
| REST／gRPC-Web／静的配信 | `server/app/http_server.py` |
| エントリポイント | `server/app/main.py` |
| MCP アダプタ | `server/mcp_adapter.py` |
| 検証用 gRPC-Web アダプタ | `server/webtest/adapter.js` |
| 起動・停止 | `server/start.sh`、`server/stop.sh` |
| API テスト | `server/test_api.py` |
| ブラウザテスト | `server/verify_browser.mjs` |
| 運用説明 | `server/README.md` |

## 付録 B. 現行検証結果（参考）

現行 Python 実装では次が記録されている。

| テスト | 件数 | 結果 |
|---|---:|---|
| `test_api.py` | 22 | 全件 pass |
| `verify_browser.mjs` | 15 | 全件 pass |

証跡：

- `server/verify/api-results.json`
- `server/verify/browser-results.json`
- `server/verify/browser-idle-happy.png`
- `server/verify/browser-wave.png`
- `server/verify/browser-reconnected.png`

この結果は Rust 実装の合格を保証するものではなく、受け入れ時に Rust バイナリで再取得する。
