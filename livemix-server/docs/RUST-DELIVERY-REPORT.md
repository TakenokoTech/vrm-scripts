# 納品報告：livemix-server Rust 移植

## 結論

- `test_api.py` は **22/22 通過**。ただしこのコンテナはカーネルに IPv6 が無く `[::1]` へ bind できないため、**アドレス `[::1]:50051` → `127.0.0.1:50051` だけを置換したコピー**で実行した。無改造の `test_api.py` は、この環境では Python 実装でも通らない。
- `verify_browser.mjs`（15 件）は**実行できていない**。エクスポートに `webtest/assets/viewer.js`・モデル・モーション資産が無く、Chromium の探索パス（`~/.cache/ms-playwright/chromium_headless_shell-1148`）もこの環境に無い。代替として実物の `webtest/adapter.js` を node 上で動かし、ビューア側の流れを検証した（9/9）。
- 現行 Python 実装との差分は §意図的差分 の 4 点（Q1/Q2 に由来）と、JSON の空白など意味を変えないもの。

## 変更・追加ファイル（`server/` 配下）

| パス | 内容 |
|---|---|
| `rust/Cargo.toml`, `rust/Cargo.lock`, `rust/build.rs` | ビルド定義。protoc は `protoc-bin-vendored`（Cargo の通常取得）で同梱 |
| `rust/src/store.rs` | 状態ストア（検証・クランプ・seq・購読配信・ウォッチドッグ） |
| `rust/src/grpc.rs` | ネイティブ gRPC（2 サービス）、購読ストリーム共通実装、認証 |
| `rust/src/http.rs` | REST／gRPC-Web／静的配信／CORS |
| `rust/src/mcp.rs`, `rust/src/tools.json` | MCP アダプタ。`tools.json` は現行 `TOOLS` を `json.dumps` で出力したもの |
| `rust/src/main.rs` | 起動、設定、graceful shutdown |
| `start.sh` | Rust バイナリ起動に更新。トークン生成は Python 不使用（`/dev/urandom`） |
| `README.md` | Rust 版の構成・ビルド・起動に更新 |
| `.gitignore` | `rust/target/`、`livemix-server`（バイナリ）、`token.txt` 等 |
| `verify/api-results.json` | Rust で再取得（22/22、上記のアドレス置換版） |

`stop.sh`、proto、テスト、`webtest/`、`app/` は未変更。バイナリ `server/livemix-server` は 7MB のためコミットしていない（`cargo build --release` → `cp target/release/livemix-server ..`）。

## 主要クレート

tokio（非同期）、tonic/prost 0.14（gRPC。`with_interceptor` で全 RPC に認証）、axum 0.8（HTTP。ルーティングは手書き fallback）、serde_json（`preserve_order`：エラー報告順を現行と揃える）、ureq（MCP の同期 REST クライアント）、async-stream。gRPC-Web は tonic-web を使わず自前フレーミング。理由：認証エラー時の HTTP 200＋トレーラ、未知メソッドの認証前 404 を現行どおりにするため。

## テスト結果

| 項目 | 結果 |
|---|---|
| `test_api.py`（アドレス置換版） | 22/22 |
| 現行 Python との差分比較（REST 44 ケース＋raw ボディ 6＋gRPC-Web 16） | 差分は下記の意図的差分と JSON 空白のみ |
| ストリーム挙動（26 項目：完了イベントの順序、Ping 10 秒、ウォッチドッグ 30 秒超、Control のエラーイベント、空パッチ、`ReportParams` の seq 規則、切断時の接続数減算 ほか） | Rust 26/26。Python 参照 24/26（2 件は下記のタイミング差） |
| 実物 `adapter.js`（node 上）＋ REST | 9/9（接続、レイヤー・呼吸・感情の反映、wave 発火と終了報告、スライダー報告） |
| MCP（§17.3 の 1〜6 を含む 15 リクエスト）の Python アダプタとの比較 | 差分 0 |
| `Control` 60Hz 相当 600 パッチ | 状態イベント 600 件を取りこぼし・順序入れ替えなしで受信 |
| SIGTERM（購読ストリーム接続中） | 0.04 秒で終了 |

## 性能（同一コンテナ、中央値 ms、loopback、逐次リクエスト）

| | Python | Rust |
|---|---:|---:|
| REST `GET /api/v1/state`（keep-alive） | 44.0 | 0.085 |
| REST `PUT /api/v1/params` | 44.0 | 0.088 |
| gRPC `GetState` | 0.505 | 0.153 |

Python の REST が約 44ms なのは、`BaseHTTPRequestHandler` がヘッダと本文を別々に送ることによる遅延（Nagle／delayed ACK と推測。原因の切り分けは未実施）。Rust への劣化なし。測定は各 300 回、共有コンテナの揺らぎあり。

## 意図的差分（§20 の質問が未回答のため仮決め）

| Q | 仮決め | 現行 Python の挙動 | 影響 |
|---|---|---|---|
| Q1 | 検証を全部通してから変更（原子的） | `{"breath":0.123,"bogus":1}` は 400 だが `breath` だけ変わる（実測で確認）。seq・配信は無し | 「400 なのに値が変わる」現象が無くなる。承認要 |
| Q2 | JSON number／boolean のみ受理 | `"0.7"`（文字列）や `true` を float として受理（実測で確認） | 該当入力が 400 になる。MCP 経由では影響なし（数値のみ送る） |
| Q2 | `NaN`／`Infinity` 表記は JSON 構文エラー（`JSON の解析に失敗しました`） | `{"breath":NaN}` は `breath が不正です`、`Infinity` は 1.0 にクランプ | エラー文言のみ異なる（400 は同じ）。`Infinity` は 400 になる |
| Q3 | `/test/` と `/test/config.js` は常時有効（現行どおり） | 同左 | 既定 loopback bind のため差なし。bind を広げる前に再検討を推奨 |
| Q4 | `protocolVersion` は固定 `2024-11-05` | 同左 | 差なし。実 MCP クライアントでの接続は未確認 |

意味を変えない差：JSON は Python が `", "` `": "` 区切り、Rust は無空白（`Content-Length` も異なる）。MCP の `content[0].text` も同様。

その他の差：

- MCP の REST が接続エラーのとき、Python はアダプタごと例外終了する。Rust は `{"error":{"code":"server_unreachable",...}}`、`isError: true` を返して継続する。
- 切断検知は Python が最大 1 秒遅れる（ポーリング）。Rust は即時。
- パラメーターは `float`（f32）で保持する。`ReportParams` の「値が変わったか」の判定は f32 同士で行うため、**REST で設定した値をビューアがそのまま報告し返した場合**、Python は double と float の不一致で変更扱いになり得るが、Rust は変更なし（seq 据え置き）。コードからの推論で、実測はしていない。アダプタは 1e-4 超の差でしか報告しないため、既存テストへの影響は無いはず。

## 未検証・未解決

1. **`[::1]:50051` の二重 bind**：実装済み（`127.0.0.1` と `[::1]` のリスナーを merge して tonic に渡す）。しかしこのコンテナには IPv6 が無く、`[::1]` 側の bind 成功は**一度も確認できていない**。bind 失敗時は警告ログを出して `127.0.0.1` のみで継続する（Python は起動失敗）。対象 VM で必ず確認すること。
2. `verify_browser.mjs` 15 件：上記のとおり未実行。対象 VM での実行が必要。
3. gRPC-Web の `application/grpc-web-text` は未対応（現行も未対応）。リクエストのプロトコル不正は、現行が例外終了になる箇所で `grpc-status: 3` のトレーラを返す。
4. `GET` 以外の未対応メソッド（`HEAD`、`DELETE` 等）は 404 JSON。現行は 501（HTML）。
5. 起動時に `LIVEMIX_ROOT` を追加（仕様外の任意設定）。MCP 単体起動時のサーバルート解決は README に記載。
