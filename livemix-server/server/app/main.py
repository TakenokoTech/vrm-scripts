"""ライブミックス外部制御サーバのエントリポイント。

起動：LIVEMIX_TOKEN（未設定なら server/token.txt を読む）/ LIVEMIX_HTTP_PORT(18080)
/ LIVEMIX_GRPC_PORT(50051)。待ち受けは 127.0.0.1 のみ。
"""
from __future__ import annotations

import logging
import os
import signal
import sys
import threading
from pathlib import Path

SERVER_DIR = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(SERVER_DIR))

from app.core import StateStore          # noqa: E402
from app.grpc_server import build_grpc_server  # noqa: E402
from app.http_server import build_http_server  # noqa: E402


def load_token() -> str:
    token = os.environ.get("LIVEMIX_TOKEN", "").strip()
    if token:
        return token
    token_file = SERVER_DIR / "token.txt"
    if token_file.exists():
        return token_file.read_text().strip()
    raise SystemExit("LIVEMIX_TOKEN が未設定で token.txt もありません（start.sh を使ってください）")


def main() -> None:
    logging.basicConfig(
        level=logging.INFO,
        format="%(asctime)s %(levelname)s %(name)s: %(message)s",
    )
    token = load_token()
    http_port = int(os.environ.get("LIVEMIX_HTTP_PORT", "18080"))
    grpc_port = int(os.environ.get("LIVEMIX_GRPC_PORT", "50051"))
    host = os.environ.get("LIVEMIX_HOST", "127.0.0.1")
    web_root = SERVER_DIR / "webtest"

    store = StateStore()
    grpc_server = build_grpc_server(store, token, host, grpc_port)
    http_server = build_http_server(store, token, host, http_port, web_root)

    grpc_server.start()
    http_thread = threading.Thread(target=http_server.serve_forever, daemon=True)
    http_thread.start()
    logging.getLogger("livemix").info(
        "LiveMix server up: http://%s:%d (REST+gRPC-Web+test viewer), gRPC %s:%d",
        host, http_port, host, grpc_port)

    stop_event = threading.Event()
    for sig in (signal.SIGTERM, signal.SIGINT):
        signal.signal(sig, lambda *_: stop_event.set())
    try:
        stop_event.wait()
    finally:
        logging.getLogger("livemix").info("shutting down")
        http_server.shutdown()
        grpc_server.stop(grace=2)
        store.close()


if __name__ == "__main__":
    main()
