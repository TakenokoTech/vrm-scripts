#!/bin/bash
# ライブミックス外部制御サーバの起動（Rust 単一バイナリ、既定 127.0.0.1 のみ）
set -e
cd "$(dirname "$0")"
if [ ! -f token.txt ]; then
  ( umask 077; head -c 32 /dev/urandom | base64 | tr '+/' '-_' | tr -d '=\n' > token.txt )
  chmod 600 token.txt
  echo "token.txt を生成しました"
fi
if [ -f server.pid ] && kill -0 "$(cat server.pid)" 2>/dev/null; then
  echo "already running (pid $(cat server.pid))"
  exit 0
fi
if [ ! -x ./livemix-server ]; then
  echo "livemix-server がありません。先に: (cd rust && cargo build --release && cp target/release/livemix-server ..)" >&2
  exit 1
fi
mkdir -p logs
nohup ./livemix-server >> logs/server.log 2>&1 &
echo $! > server.pid
echo "started pid $(cat server.pid) — log: logs/server.log"
