"""ネイティブ gRPC サーバ：LiveMixViewer / LiveMixController（仕様 §3）。

認証は全 RPC 共通で Authorization: Bearer <token> メタデータを必須とする（§6.2）。
"""
from __future__ import annotations

import logging
import queue
import time
from concurrent import futures

import grpc

from .core import ApiError, StateStore, now_ms
from .gen import livemix_pb2 as pb
from .gen import livemix_pb2_grpc as pb_grpc

log = logging.getLogger("livemix.grpc")

_GRPC_CODE = {
    "INVALID_ARGUMENT": grpc.StatusCode.INVALID_ARGUMENT,
    "FAILED_PRECONDITION": grpc.StatusCode.FAILED_PRECONDITION,
    "UNAVAILABLE": grpc.StatusCode.UNAVAILABLE,
}


def _abort_api_error(context, err: ApiError):
    context.abort(_GRPC_CODE.get(err.grpc_code, grpc.StatusCode.INTERNAL), err.message)


class _AuthInterceptor(grpc.ServerInterceptor):
    def __init__(self, token: str):
        self._expected = f"Bearer {token}"

    def intercept_service(self, continuation, handler_call_details):
        md = dict(handler_call_details.invocation_metadata)
        if md.get("authorization") == self._expected:
            return continuation(handler_call_details)
        handler = continuation(handler_call_details)
        if handler is None:
            return None

        def deny(request, context):
            context.abort(grpc.StatusCode.UNAUTHENTICATED, "invalid or missing token")

        if handler.request_streaming and handler.response_streaming:
            return grpc.stream_stream_rpc_method_handler(
                deny, handler.request_deserializer, handler.response_serializer)
        if handler.request_streaming:
            return grpc.stream_unary_rpc_method_handler(
                deny, handler.request_deserializer, handler.response_serializer)
        if handler.response_streaming:
            return grpc.unary_stream_rpc_method_handler(
                deny, handler.request_deserializer, handler.response_serializer)
        return grpc.unary_unary_rpc_method_handler(
            deny, handler.request_deserializer, handler.response_serializer)


class ViewerServicer(pb_grpc.LiveMixViewerServicer):
    def __init__(self, store: StateStore):
        self.store = store

    def SubscribeState(self, request, context):
        store = self.store
        q = store.subscribe()
        store.viewer_stream_opened()
        log.info("viewer SubscribeState open (session=%s)", request.session_id)
        try:
            yield pb.StateEvent(state=store.snapshot())
            last_ping = time.monotonic()
            while context.is_active():
                try:
                    event = q.get(timeout=1.0)
                    yield event
                except queue.Empty:
                    pass
                if time.monotonic() - last_ping >= 10.0:
                    last_ping = time.monotonic()
                    yield pb.StateEvent(ping=pb.ServerPing(server_time_unix_ms=now_ms()))
        finally:
            store.unsubscribe(q)
            store.viewer_stream_closed()
            log.info("viewer SubscribeState closed (session=%s)", request.session_id)

    def ReportParams(self, request, context):
        try:
            seq = self.store.report_params(request.patch, request.layer_mode_on)
        except ApiError as e:
            _abort_api_error(context, e)
        return pb.Ack(seq=seq)

    def ReportPlayback(self, request, context):
        seq = self.store.report_playback(
            request.active_gesture, request.gesture_phase, request.building)
        return pb.Ack(seq=seq)

    def Heartbeat(self, request, context):
        return pb.HeartbeatResponse(server_time_unix_ms=now_ms())

    def GetState(self, request, context):
        return self.store.snapshot()


class ControllerServicer(pb_grpc.LiveMixControllerServicer):
    def __init__(self, store: StateStore):
        self.store = store

    def GetState(self, request, context):
        return self.store.snapshot()

    def TriggerGesture(self, request, context):
        try:
            snap = self.store.trigger_gesture(request.name, "controller")
        except ApiError as e:
            _abort_api_error(context, e)
        return pb.TriggerGestureResponse(accepted=True, seq=snap.seq)

    def SetEmotion(self, request, context):
        try:
            return self.store.set_emotion(request.emotion, request.emotion_w, "controller")
        except ApiError as e:
            _abort_api_error(context, e)

    def Control(self, request_iterator, context):
        store = self.store
        q = store.subscribe()
        import threading
        stop = threading.Event()

        def reader():
            try:
                for req in request_iterator:
                    kind = req.WhichOneof("payload")
                    try:
                        if kind == "set_params":
                            store.apply_proto_patch(req.set_params, "controller")
                        elif kind == "trigger":
                            store.trigger_gesture(req.trigger.name, "controller")
                        elif kind == "ping":
                            q.put(pb.StateEvent(pong=pb.Pong(
                                client_time_unix_ms=req.ping.client_time_unix_ms,
                                server_time_unix_ms=now_ms())))
                        elif kind == "resync":
                            q.put(pb.StateEvent(state=store.snapshot()))
                    except ApiError as e:
                        q.put(pb.StateEvent(error=pb.ErrorEvent(code=e.code, message=e.message)))
            except Exception:
                log.exception("controller Control reader failed")
            finally:
                stop.set()

        t = threading.Thread(target=reader, daemon=True)
        t.start()
        try:
            # 接続直後にスナップショットを1回送る（§3.4）
            yield pb.StateEvent(state=store.snapshot())
            while context.is_active() and not stop.is_set():
                try:
                    yield q.get(timeout=1.0)
                except queue.Empty:
                    continue
        finally:
            store.unsubscribe(q)


def build_grpc_server(store: StateStore, token: str, host: str, port: int) -> grpc.Server:
    server = grpc.server(
        futures.ThreadPoolExecutor(max_workers=32),
        interceptors=[_AuthInterceptor(token)],
    )
    pb_grpc.add_LiveMixViewerServicer_to_server(ViewerServicer(store), server)
    pb_grpc.add_LiveMixControllerServicer_to_server(ControllerServicer(store), server)
    server.add_insecure_port(f"{host}:{port}")
    if host in ("127.0.0.1", "localhost"):
        # この VM では grpcio クライアントの IPv4 ループバック接続（v4-mapped
        # IPv6 ソケット）がランタイムのネットワーク層に飲み込まれて届かない。
        # IPv6 ループバックは届くため、[::1] にも同じポートで待ち受ける。
        server.add_insecure_port(f"[::1]:{port}")
    return server
