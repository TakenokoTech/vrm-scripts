# ライブミックス外部制御サーバ（VM 実装）

仕様：`../docs/EXTERNAL-CONTROL-SPEC.md`（v2、gRPC-Web ベース）。
2026-12-02 のユーザー決定「vmで動くようにして」に基づく VM 実装。公開はしない（127.0.0.1 のみ）。

> **Rust 版（本書）。正解は現行 Python 実装（`app/*.py`、`mcp_adapter.py`）の観測可能な振る舞い。**
> Python 実装は参照用に残してあり、通常起動では使わない。`app/gen/` は `test_api.py` が import する。

## 構成

| 部品 | 実体 |
|---|---|
| サーバ本体 | `rust/`（Tokio / tonic / axum）。単一バイナリ `livemix-server`。状態の正本＋全チャンネルへの配信 |
| 状態ストア | `rust/src/store.rs`。全経路が共有し、変更ごとに seq+1 と購読者への完全スナップショット配信を直列化 |
| ネイティブ gRPC | `rust/src/grpc.rs`。LiveMixViewer / LiveMixController、ポート 50051（`127.0.0.1` と `[::1]`） |
| gRPC-Web・REST・検証用配信 | `rust/src/http.rs`。HTTP ポート 18080。gRPC-Web は自前フレーミング（ルーティング手書き。検証順序を現行どおりに保つため） |
| MCP アダプタ | `rust/src/mcp.rs`。`livemix-server mcp-adapter`（stdio JSON-RPC、ツール 7 件、定義は `rust/src/tools.json`＝現行 `TOOLS` から生成） |
| 検証用ビューア | `webtest/`（無改変） |
| プロトコル定義 | `livemix.proto`（`rust/build.rs` が同梱 protoc で生成。ネットワーク取得なし） |

## ビルド・起動・停止

```sh
(cd rust && cargo build --release && cp target/release/livemix-server ..)
./start.sh    # token.txt が無ければ生成（chmod 600、Python 不要）。logs/server.log に追記、server.pid 記録
./stop.sh     # SIGTERM。購読ストリーム中でも即時に終了する
curl http://127.0.0.1:18080/healthz
```

環境変数：`LIVEMIX_TOKEN`（無ければ token.txt）／`LIVEMIX_HTTP_PORT`（18080）／`LIVEMIX_GRPC_PORT`（50051）／`LIVEMIX_HOST`（127.0.0.1）／
`LIVEMIX_ROOT`（任意：サーバルートの上書き。既定は実行バイナリのあるディレクトリで、`token.txt` と `webtest/` をそこから探す）。

MCP アダプタ（MCP クライアントから stdio で起動。`LIVEMIX_BASE` で REST の宛先変更、既定 `http://127.0.0.1:18080`）：

```sh
/path/to/server/livemix-server mcp-adapter
```

トークンは `LIVEMIX_TOKEN`、無ければバイナリと同じディレクトリの `token.txt`。別の場所へバイナリを置く場合は `LIVEMIX_ROOT` を指定する。

## 検証

```sh
.venv/bin/python test_api.py        # REST＋ネイティブ gRPC：22項目（クライアントは Python のまま。.venv は grpcio が要る）
node verify_browser.mjs             # ヘッドレス Chromium 実レンダリング：15項目
```

## この VM 固有の注意（実測）

- **grpcio クライアントは IPv4 ループバック（127.0.0.1）へ接続できない**（ランタイムの
  ネットワーク層で接続が飲み込まれる。AF_INET の生ソケットと HTTP は問題なし）。
  そのため gRPC サーバは `127.0.0.1` と `[::1]` の両方に bind し、**VM 内の gRPC
  クライアントは `[::1]:50051` を使う**こと（test_api.py がそうしている）。
- シェルの egress プロキシ環境変数は no_proxy に localhost を含むため通常は無害。
- ヘッドレス Chromium の描画は約 5fps（SwiftShader＋共有1.5コア）。検証の数値判定は
  絶対値ではなく同一 run 内の相対比較にしている。

## 常駐化について

現状は `start.sh` による手動起動（nohup）。/etc/systemd はこの VM では永続しない
（AGENTS.md の教訓）ため使っていない。VM 差し替え時の自動起動は未整備で、
必要になったらランタイム管理下の仕組み（hook 等）で別途設計する。

## 残件

- ホスト版（muse.ai 上の）単独ビューアからこのサーバへの接続は未対応
  （HTTPS 化と到達経路＝Tailscale 証明書等が別途必要。今回の範囲外）。
- 仕草の再生フェーズ（in/play/out）と終了報告はアダプタ側の推定
  （クリップ長からの換算）。正確な報告にはビューア本体へのフック追加が要る。
- トークンは v1 として単一共有（読み取り専用の分離は未実施）。
