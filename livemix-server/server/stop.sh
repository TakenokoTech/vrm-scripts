#!/bin/bash
cd "$(dirname "$0")"
if [ -f server.pid ]; then
  pid=$(cat server.pid)
  if kill -0 "$pid" 2>/dev/null; then
    kill "$pid"
    echo "stopped pid $pid"
  else
    echo "not running (stale pid file)"
  fi
  rm -f server.pid
else
  echo "no pid file"
fi
