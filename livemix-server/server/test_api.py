"""REST + ネイティブ gRPC の疎通検証（ビューアなしでできる範囲）。

使い方： .venv/bin/python test_api.py
サーバが起動していること（./start.sh）。結果を verify/api-results.json にも書く。
"""
from __future__ import annotations

import json
import sys
import time
import urllib.request
import urllib.error
from pathlib import Path

SERVER_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(SERVER_DIR))

import grpc  # noqa: E402
from app.gen import livemix_pb2 as pb          # noqa: E402
from app.gen import livemix_pb2_grpc as pb_grpc  # noqa: E402

BASE = "http://127.0.0.1:18080"
# この VM では grpcio の IPv4 ループバック接続が届かないため [::1] を使う（README 参照）
GRPC_ADDR = "[::1]:50051"
TOKEN = (SERVER_DIR / "token.txt").read_text().strip()

results: list[tuple[str, bool, str]] = []


def check(name: str, ok: bool, detail: str = "") -> None:
    results.append((name, ok, detail))
    print(f"[{'PASS' if ok else 'FAIL'}] {name} {detail}")


def http(method: str, path: str, body: dict | None = None, token: str | None = TOKEN,
         headers: dict | None = None):
    req = urllib.request.Request(BASE + path, method=method)
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    for k, v in (headers or {}).items():
        req.add_header(k, v)
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        req.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(req, data=data, timeout=5) as resp:
            return resp.status, json.loads(resp.read().decode())
    except urllib.error.HTTPError as e:
        raw = e.read().decode()
        try:
            return e.code, json.loads(raw)
        except Exception:
            return e.code, {"raw": raw}


def main() -> int:
    # --- REST ---
    st, body = http("GET", "/healthz", token=None)
    check("healthz", st == 200 and body.get("ok") is True, f"status={st}")

    st, _ = http("GET", "/api/v1/state", token=None)
    check("REST tokenなしは401", st == 401, f"status={st}")
    st, _ = http("GET", "/api/v1/state", token="wrong-token")
    check("REST 不正トークンは401", st == 401, f"status={st}")

    st, body = http("GET", "/api/v1/state")
    check("REST state取得", st == 200 and "params" in body, f"seq={body.get('seq')}")

    st, body = http("PUT", "/api/v1/params", {"breath": 0.6, "base": 0.5})
    check("REST params部分更新", st == 200 and abs(body["params"]["breath"] - 0.6) < 1e-6
          and abs(body["params"]["base"] - 0.5) < 1e-6 and body["lastWriter"] == "rest",
          f"breath={body['params']['breath']:.2f} base={body['params']['base']:.2f}")

    st, body = http("PUT", "/api/v1/params", {"breath": 5.0})
    check("REST 範囲外はクランプ", st == 200 and body["params"]["breath"] == 1.0,
          f"breath={body['params']['breath']}")

    st, body = http("PUT", "/api/v1/emotion", {"emotion": "happy", "emotionW": 0.9})
    check("REST emotion設定", st == 200 and body["params"]["emotion"] == "happy",
          f"emotion={body['params']['emotion']}")

    st, body = http("PUT", "/api/v1/emotion", {"emotion": "bogus"})
    check("REST enum外emotionは400", st == 400 and body["error"]["code"] == "invalid_param",
          f"status={st}")

    st, body = http("POST", "/api/v1/gestures/wave")
    check("REST レイヤーOFF中の仕草は409", st == 409 and body["error"]["code"] == "layer_mode_off",
          f"status={st}")

    st, body = http("POST", "/api/v1/layer-mode", {"on": True})
    check("REST layer-mode on", st == 200 and body["layerModeOn"] is True, f"seq={body.get('seq')}")

    st, body = http("POST", "/api/v1/gestures/wave")
    check("REST ビューア未接続の仕草は503", st == 503 and body["error"]["code"] == "viewer_not_connected",
          f"status={st}")

    st, body = http("POST", "/api/v1/gestures/bogus")
    check("REST 未知の仕草は400", st == 400, f"status={st}")

    # MCP アダプタ経由の writer 記録
    st, body = http("PUT", "/api/v1/params", {"gesture": 0.7}, headers={"X-Livemix-Writer": "mcp"})
    check("REST writer=mcp の記録", st == 200 and body["lastWriter"] == "mcp",
          f"lastWriter={body.get('lastWriter')}")

    # --- ネイティブ gRPC ---
    # 認証なしは弾かれる
    ch = grpc.insecure_channel(GRPC_ADDR)
    stub_c = pb_grpc.LiveMixControllerStub(ch)
    try:
        stub_c.GetState(pb.GetStateRequest(), timeout=5)
        check("gRPC トークンなしは UNAUTHENTICATED", False, "受理されてしまった")
    except grpc.RpcError as e:
        check("gRPC トークンなしは UNAUTHENTICATED",
              e.code() == grpc.StatusCode.UNAUTHENTICATED, f"code={e.code()}")

    md = [("authorization", f"Bearer {TOKEN}")]
    snap = stub_c.GetState(pb.GetStateRequest(), metadata=md, timeout=5)
    check("gRPC GetState", snap.params.gesture == 0.7 or abs(snap.params.gesture - 0.7) < 1e-6,
          f"seq={snap.seq} gesture={snap.params.gesture:.2f}")

    # Control 双方向ストリーム：接続直後スナップショット→Ping/Pong→SetParams のイベント
    def req_gen():
        yield pb.ControlRequest(ping=pb.Ping(client_time_unix_ms=12345))
        time.sleep(0.2)
        yield pb.ControlRequest(set_params=pb.ParamsPatch(base=0.33))
        time.sleep(0.2)
        yield pb.ControlRequest(resync=pb.ResyncRequest())

    events = []
    try:
        stream = stub_c.Control(req_gen(), metadata=md, timeout=8)
        deadline = time.time() + 6
        for ev in stream:
            events.append(ev)
            if time.time() > deadline:
                break
            if len(events) >= 5:
                break
    except grpc.RpcError as e:
        check("gRPC Control ストリーム", False, f"{e.code()} {e.details()}")
    kinds = [ev.WhichOneof("payload") for ev in events]
    check("gRPC Control 初回スナップショット", len(events) >= 1 and kinds[0] == "state",
          f"kinds={kinds}")
    check("gRPC Control Ping→Pong", "pong" in kinds, f"kinds={kinds}")
    state_events = [ev.state for ev in events if ev.WhichOneof("payload") == "state"]
    check("gRPC Control SetParams がイベントに反映",
          any(abs(s.params.base - 0.33) < 1e-6 and s.last_writer == "controller" for s in state_events),
          f"states={len(state_events)}")

    # Viewer SubscribeState：冒頭スナップショット→REST変更が差分として届く
    stub_v = pb_grpc.LiveMixViewerStub(ch)
    stream = stub_v.SubscribeState(pb.SubscribeStateRequest(session_id="test-native"), metadata=md, timeout=10)
    first = next(stream)
    check("gRPC Viewer SubscribeState 冒頭スナップショット",
          first.WhichOneof("payload") == "state", f"seq={first.state.seq}")
    http("PUT", "/api/v1/params", {"breath": 0.42})
    got = None
    deadline = time.time() + 5
    for ev in stream:
        if ev.WhichOneof("payload") == "state" and abs(ev.state.params.breath - 0.42) < 1e-6:
            got = ev
            break
        if time.time() > deadline:
            break
    check("gRPC Viewer 差分配信", got is not None,
          f"seq={got.state.seq if got else '-'}")
    stream.cancel()

    # ビューア接続中に unary TriggerGesture（この時点では native viewer が購読中）
    stream2 = stub_v.SubscribeState(pb.SubscribeStateRequest(session_id="test-native2"), metadata=md, timeout=10)
    next(stream2)
    time.sleep(0.3)
    resp = stub_c.TriggerGesture(pb.TriggerGestureRequest(name="nod"), metadata=md, timeout=5)
    check("gRPC TriggerGesture（ビューア接続中）", resp.accepted, f"seq={resp.seq}")
    ack = stub_v.ReportPlayback(
        pb.ReportPlaybackRequest(active_gesture="", gesture_phase="idle", building=False),
        metadata=md, timeout=5)
    check("gRPC ReportPlayback 受理", ack.seq >= resp.seq, f"ack.seq={ack.seq}")
    stream2.cancel()

    # 後始末：レイヤーを切って既定へ寄せる
    http("POST", "/api/v1/layer-mode", {"on": False})
    http("PUT", "/api/v1/params", {"base": 1.0, "breath": 0.35, "gesture": 0.85, "emotion": "", "emotionW": 0.8})

    out = SERVER_DIR / "verify"
    out.mkdir(exist_ok=True)
    (out / "api-results.json").write_text(json.dumps(
        [{"name": n, "pass": ok, "detail": d} for n, ok, d in results],
        ensure_ascii=False, indent=2))
    failed = [n for n, ok, _ in results if not ok]
    print(f"\n{len(results) - len(failed)}/{len(results)} passed")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
