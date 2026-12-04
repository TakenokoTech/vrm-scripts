"""HTTP サーバ：REST（§4）＋ gRPC-Web イン・プロセス実装（§3.1/§8-1a）＋検証用ビューア配信。

gRPC-Web のフレーミング（1byte フラグ + 4byte BE 長 + ペイロード、末尾に
grpc-status を含むトレーラフレーム）を直接実装し、ネイティブ gRPC と同じ
StateStore を共有する。待ち受けは 127.0.0.1 のみ（§6.1）。
"""
from __future__ import annotations

import json
import logging
import mimetypes
import os
import queue
import struct
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from .core import ApiError, StateStore, now_ms
from .gen import livemix_pb2 as pb

log = logging.getLogger("livemix.http")

GRPC_STATUS = {"OK": 0, "INVALID_ARGUMENT": 3, "FAILED_PRECONDITION": 9,
               "INTERNAL": 13, "UNAVAILABLE": 14, "UNAUTHENTICATED": 16}
API_TO_GRPC = {"invalid_param": "INVALID_ARGUMENT",
               "layer_mode_off": "FAILED_PRECONDITION",
               "viewer_not_connected": "UNAVAILABLE"}

VIEWER_METHODS = {
    "SubscribeState": (pb.SubscribeStateRequest, True),
    "ReportParams": (pb.ReportParamsRequest, False),
    "ReportPlayback": (pb.ReportPlaybackRequest, False),
    "Heartbeat": (pb.HeartbeatRequest, False),
    "GetState": (pb.GetStateRequest, False),
}


def _frame(payload: bytes, flag: int = 0) -> bytes:
    return struct.pack(">BI", flag, len(payload)) + payload


def _trailer_frame(status: int, message: str = "") -> bytes:
    text = f"grpc-status: {status}\r\n"
    if message:
        text += f"grpc-message: {urllib.parse.quote(message, safe='')}\r\n"
    return _frame(text.encode("ascii"), 0x80)


def _parse_frames(body: bytes) -> list[tuple[int, bytes]]:
    frames = []
    i = 0
    while i + 5 <= len(body):
        flag = body[i]
        (length,) = struct.unpack(">I", body[i + 1:i + 5])
        frames.append((flag, body[i + 5:i + 5 + length]))
        i += 5 + length
    return frames


class _Ctx:
    def __init__(self, store: StateStore, token: str, web_root: Path):
        self.store = store
        self.token = token
        self.web_root = web_root


def make_handler(ctx: _Ctx):
    store = ctx.store
    expected_auth = f"Bearer {ctx.token}"

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        server_version = "LiveMixHTTP/0.1"

        # ---------- 共通 ----------
        def log_message(self, fmt, *args):  # 標準のアクセスログを logging へ
            log.debug("http %s", fmt % args)

        def _authed(self) -> bool:
            return self.headers.get("Authorization") == expected_auth

        def _writer(self) -> str:
            return "mcp" if self.headers.get("X-Livemix-Writer") == "mcp" else "rest"

        def _send_json(self, status: int, obj: dict) -> None:
            body = json.dumps(obj, ensure_ascii=False).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def _send_api_error(self, err: ApiError) -> None:
            self._send_json(err.http_status, {"error": {"code": err.code, "message": err.message}})

        def _read_json(self) -> dict:
            length = int(self.headers.get("Content-Length") or 0)
            raw = self.rfile.read(length) if length else b""
            if not raw:
                return {}
            try:
                data = json.loads(raw.decode("utf-8"))
            except Exception:
                raise ApiError("invalid_param", "JSON の解析に失敗しました", 400, "INVALID_ARGUMENT")
            if not isinstance(data, dict):
                raise ApiError("invalid_param", "JSON オブジェクトが必要です", 400, "INVALID_ARGUMENT")
            return data

        # ---------- CORS（gRPC-Web 用、§6.2） ----------
        def _cors_headers(self) -> None:
            origin = self.headers.get("Origin") or ""
            if origin.startswith("http://127.0.0.1") or origin.startswith("http://localhost"):
                self.send_header("Access-Control-Allow-Origin", origin)
                self.send_header("Vary", "Origin")
            self.send_header("Access-Control-Allow-Headers",
                             "Authorization, Content-Type, X-Grpc-Web, X-User-Agent, X-Livemix-Writer")
            self.send_header("Access-Control-Allow-Methods", "GET, POST, PUT, OPTIONS")
            self.send_header("Access-Control-Expose-Headers", "Grpc-Status, Grpc-Message")

        def do_OPTIONS(self):
            self.send_response(204)
            self._cors_headers()
            self.send_header("Content-Length", "0")
            self.end_headers()

        # ---------- GET ----------
        def do_GET(self):
            path = urllib.parse.urlparse(self.path).path
            try:
                if path == "/healthz":
                    self._send_json(200, {"ok": True, "time": now_ms()})
                elif path == "/api/v1/state":
                    if not self._authed():
                        return self._send_json(401, {"error": {"code": "unauthorized", "message": "トークンが不正です"}})
                    self._send_json(200, store.snapshot_json())
                elif path == "/test/config.js":
                    body = ("window.LIVEMIX_CONFIG=" + json.dumps({
                        "token": ctx.token,
                        "grpcWebPath": "/livemix.v1.LiveMixViewer",
                    }) + ";").encode("utf-8")
                    self.send_response(200)
                    self.send_header("Content-Type", "application/javascript")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                elif path == "/" :
                    self.send_response(302)
                    self.send_header("Location", "/test/")
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                elif path.startswith("/test/"):
                    self._serve_static(path[len("/test/"):])
                else:
                    self._send_json(404, {"error": {"code": "not_found", "message": path}})
            except BrokenPipeError:
                pass

        def _serve_static(self, rel: str) -> None:
            rel = urllib.parse.unquote(rel)
            if rel in ("", "/"):
                rel = "index.html"
            target = (ctx.web_root / rel).resolve()
            if not str(target).startswith(str(ctx.web_root.resolve())) or not target.is_file():
                self._send_json(404, {"error": {"code": "not_found", "message": rel}})
                return
            ctype = mimetypes.guess_type(str(target))[0] or "application/octet-stream"
            size = target.stat().st_size
            self.send_response(200)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(size))
            self.end_headers()
            with target.open("rb") as f:
                while True:
                    chunk = f.read(1 << 16)
                    if not chunk:
                        break
                    self.wfile.write(chunk)

        # ---------- POST / PUT ----------
        def do_POST(self):
            path = urllib.parse.urlparse(self.path).path
            try:
                if path.startswith("/livemix.v1.LiveMixViewer/"):
                    self._grpc_web(path.rsplit("/", 1)[1])
                elif path.startswith("/api/v1/gestures/"):
                    if not self._authed():
                        return self._send_json(401, {"error": {"code": "unauthorized", "message": "トークンが不正です"}})
                    name = urllib.parse.unquote(path[len("/api/v1/gestures/"):])
                    snap = store.trigger_gesture(name, self._writer())
                    self._send_json(200, {"accepted": True, "seq": snap.seq})
                elif path == "/api/v1/layer-mode":
                    if not self._authed():
                        return self._send_json(401, {"error": {"code": "unauthorized", "message": "トークンが不正です"}})
                    data = self._read_json()
                    if not isinstance(data.get("on"), bool):
                        raise ApiError("invalid_param", "on は真偽値で指定してください", 400, "INVALID_ARGUMENT")
                    snap = store.set_layer_mode(data["on"], self._writer())
                    self._send_json(200, {"layerModeOn": snap.layer_mode_on, "seq": snap.seq})
                else:
                    self._send_json(404, {"error": {"code": "not_found", "message": path}})
            except ApiError as e:
                self._send_api_error(e)
            except BrokenPipeError:
                pass

        def do_PUT(self):
            path = urllib.parse.urlparse(self.path).path
            try:
                if not self._authed():
                    return self._send_json(401, {"error": {"code": "unauthorized", "message": "トークンが不正です"}})
                if path == "/api/v1/params":
                    data = self._read_json()
                    store.apply_patch(data, self._writer())
                    self._send_json(200, store.snapshot_json())
                elif path == "/api/v1/emotion":
                    data = self._read_json()
                    if "emotion" not in data:
                        raise ApiError("invalid_param", "emotion が必要です", 400, "INVALID_ARGUMENT")
                    store.set_emotion(data["emotion"], data.get("emotionW"), self._writer())
                    self._send_json(200, store.snapshot_json())
                else:
                    self._send_json(404, {"error": {"code": "not_found", "message": path}})
            except ApiError as e:
                self._send_api_error(e)
            except BrokenPipeError:
                pass

        # ---------- gRPC-Web ----------
        def _grpc_web(self, method: str) -> None:
            if method not in VIEWER_METHODS:
                self.send_response(404)
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            req_cls, streaming = VIEWER_METHODS[method]
            length = int(self.headers.get("Content-Length") or 0)
            body = self.rfile.read(length) if length else b""
            if not self._authed():
                payload = _trailer_frame(GRPC_STATUS["UNAUTHENTICATED"], "invalid or missing token")
                self._grpc_web_respond(payload)
                return
            frames = _parse_frames(body)
            req = req_cls()
            if frames:
                req.ParseFromString(frames[0][1])
            try:
                if streaming:
                    self._grpc_web_subscribe(req)
                else:
                    resp = self._grpc_web_unary(method, req)
                    payload = _frame(resp.SerializeToString()) + _trailer_frame(0)
                    self._grpc_web_respond(payload)
            except ApiError as e:
                status = GRPC_STATUS[API_TO_GRPC.get(e.code, "INTERNAL")]
                self._grpc_web_respond(_trailer_frame(status, e.message))

        def _grpc_web_respond(self, payload: bytes) -> None:
            self.send_response(200)
            self._cors_headers()
            self.send_header("Content-Type", "application/grpc-web+proto")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def _grpc_web_unary(self, method: str, req):
            if method == "ReportParams":
                seq = store.report_params(req.patch, req.layer_mode_on)
                return pb.Ack(seq=seq)
            if method == "ReportPlayback":
                seq = store.report_playback(req.active_gesture, req.gesture_phase, req.building)
                return pb.Ack(seq=seq)
            if method == "Heartbeat":
                return pb.HeartbeatResponse(server_time_unix_ms=now_ms())
            if method == "GetState":
                return store.snapshot()
            raise ApiError("invalid_param", f"未知のメソッドです: {method}", 400, "INVALID_ARGUMENT")

        def _grpc_web_subscribe(self, req) -> None:
            q = store.subscribe()
            store.viewer_stream_opened()
            log.info("grpc-web SubscribeState open (session=%s)", req.session_id)
            self.send_response(200)
            self._cors_headers()
            self.send_header("Content-Type", "application/grpc-web+proto")
            self.send_header("Transfer-Encoding", "chunked")
            self.end_headers()

            def send(payload: bytes) -> None:
                self.wfile.write(b"%x\r\n" % len(payload) + payload + b"\r\n")
                self.wfile.flush()

            try:
                send(_frame(pb.StateEvent(state=store.snapshot()).SerializeToString()))
                last_ping = time.monotonic()
                while True:
                    try:
                        event = q.get(timeout=1.0)
                        send(_frame(event.SerializeToString()))
                        continue
                    except queue.Empty:
                        pass
                    if time.monotonic() - last_ping >= 10.0:
                        last_ping = time.monotonic()
                        ping = pb.StateEvent(ping=pb.ServerPing(server_time_unix_ms=now_ms()))
                        send(_frame(ping.SerializeToString()))
            except (BrokenPipeError, ConnectionResetError):
                pass
            finally:
                try:
                    self.wfile.write(b"0\r\n\r\n")
                except Exception:
                    pass
                store.unsubscribe(q)
                store.viewer_stream_closed()
                log.info("grpc-web SubscribeState closed (session=%s)", req.session_id)

    return Handler


def build_http_server(store: StateStore, token: str, host: str, port: int, web_root: Path) -> ThreadingHTTPServer:
    ctx = _Ctx(store, token, web_root)
    server = ThreadingHTTPServer((host, port), make_handler(ctx))
    server.daemon_threads = True
    return server
