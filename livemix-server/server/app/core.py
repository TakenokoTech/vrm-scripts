"""ライブミックス外部制御サーバ：状態の正本（EXTERNAL-CONTROL-SPEC v2 §2）。

単一の StateStore が全経路（gRPC / gRPC-Web / REST / MCP経由REST）の状態を持ち、
変更のたびに購読者全員へ StateEvent を配信する。last-write-wins（§2.3）。
"""
from __future__ import annotations

import logging
import queue
import threading
import time

from .gen import livemix_pb2 as pb

log = logging.getLogger("livemix.core")

EMOTIONS = {"", "happy", "angry", "sad", "relaxed", "surprised"}
GESTURES = {"wave", "nod", "clap"}
FLOAT_KEYS = ("base", "breath", "gesture", "emotionW")  # JSON 側のキー名で統一
PATCH_TO_PARAM = {
    "base": "base",
    "breath_on": "breathOn",
    "breath": "breath",
    "gesture": "gesture",
    "emotion": "emotion",
    "emotion_w": "emotionW",
}
# REST/JSON 側のキー名 → proto 側
JSON_TO_PROTO = {v: k for k, v in PATCH_TO_PARAM.items()}

DEFAULT_PARAMS = {
    "base": 1.0,
    "breathOn": True,
    "breath": 0.35,
    "gesture": 0.85,
    "emotion": "",
    "emotionW": 0.8,
}


class ApiError(Exception):
    """REST の HTTP ステータスと gRPC コードへ写せる業務エラー。"""

    def __init__(self, code: str, message: str, http_status: int, grpc_code: str):
        super().__init__(message)
        self.code = code
        self.message = message
        self.http_status = http_status
        self.grpc_code = grpc_code


def invalid_param(message: str) -> ApiError:
    return ApiError("invalid_param", message, 400, "INVALID_ARGUMENT")


def clamp01(value, name: str) -> float:
    try:
        v = float(value)
    except (TypeError, ValueError):
        raise invalid_param(f"{name} は数値で指定してください")
    if v != v:  # NaN
        raise invalid_param(f"{name} が不正です")
    return min(1.0, max(0.0, v))


def check_emotion(value) -> str:
    if not isinstance(value, str):
        raise invalid_param("emotion は文字列で指定してください")
    v = "" if value == "none" else value
    if v not in EMOTIONS:
        raise invalid_param(f"emotion が不正です: {value!r}")
    return v


def now_ms() -> int:
    return int(time.time() * 1000)


class StateStore:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._params = dict(DEFAULT_PARAMS)
        self._layer_mode_on = False
        self._building = False
        self._active_gesture = ""
        self._gesture_phase = "idle"
        self._gesture_started_at = 0.0
        self._last_writer = "server"
        self._seq = 0
        self._updated_at = now_ms()
        self._subscribers: set[queue.Queue] = set()
        self._viewer_streams = 0
        self._last_gesture_finished: tuple[str, int] | None = None
        self._stop = threading.Event()
        self._watchdog = threading.Thread(target=self._watchdog_loop, daemon=True)
        self._watchdog.start()

    # ---------- スナップショット ----------
    def _snapshot_locked(self) -> pb.StateSnapshot:
        p = self._params
        return pb.StateSnapshot(
            seq=self._seq,
            params=pb.Params(
                base=p["base"],
                breath_on=p["breathOn"],
                breath=p["breath"],
                gesture=p["gesture"],
                emotion=p["emotion"],
                emotion_w=p["emotionW"],
            ),
            layer_mode_on=self._layer_mode_on,
            building=self._building,
            active_gesture=self._active_gesture,
            gesture_phase=self._gesture_phase,
            last_writer=self._last_writer,
            updated_at_unix_ms=self._updated_at,
        )

    def snapshot(self) -> pb.StateSnapshot:
        with self._lock:
            return self._snapshot_locked()

    def snapshot_json(self) -> dict:
        snap = self.snapshot()
        return {
            "seq": snap.seq,
            "params": {
                "base": snap.params.base,
                "breathOn": snap.params.breath_on,
                "breath": snap.params.breath,
                "gesture": snap.params.gesture,
                "emotion": snap.params.emotion,
                "emotionW": snap.params.emotion_w,
            },
            "layerModeOn": snap.layer_mode_on,
            "building": snap.building,
            "activeGesture": snap.active_gesture or None,
            "gesturePhase": snap.gesture_phase,
            "lastWriter": snap.last_writer,
            "viewerConnected": self.viewer_connected(),
            "updatedAt": snap.updated_at_unix_ms,
        }

    # ---------- 購読 ----------
    def subscribe(self) -> queue.Queue:
        q: queue.Queue = queue.Queue(maxsize=512)
        with self._lock:
            self._subscribers.add(q)
        return q

    def unsubscribe(self, q: queue.Queue) -> None:
        with self._lock:
            self._subscribers.discard(q)

    def _broadcast_locked(self, event: pb.StateEvent) -> None:
        for q in list(self._subscribers):
            try:
                q.put_nowait(event)
            except queue.Full:
                log.warning("subscriber queue full; dropping event")

    def _mutated_locked(self, writer: str) -> pb.StateSnapshot:
        self._seq += 1
        self._last_writer = writer
        self._updated_at = now_ms()
        snap = self._snapshot_locked()
        self._broadcast_locked(pb.StateEvent(state=snap))
        return snap

    # ---------- ビューア接続の追跡 ----------
    def viewer_stream_opened(self) -> None:
        with self._lock:
            self._viewer_streams += 1

    def viewer_stream_closed(self) -> None:
        with self._lock:
            self._viewer_streams = max(0, self._viewer_streams - 1)

    def viewer_connected(self) -> bool:
        with self._lock:
            return self._viewer_streams > 0

    # ---------- 書き込み ----------
    def apply_patch(self, patch: dict, writer: str) -> pb.StateSnapshot:
        """patch は JSON 名（base/breathOn/...）の部分辞書。"""
        with self._lock:
            for key, value in patch.items():
                if key in FLOAT_KEYS or key in ("base",):
                    self._params[key] = clamp01(value, key)
                elif key == "breathOn":
                    if not isinstance(value, bool):
                        raise invalid_param("breathOn は真偽値で指定してください")
                    self._params["breathOn"] = value
                elif key == "emotion":
                    self._params["emotion"] = check_emotion(value)
                else:
                    raise invalid_param(f"未知のパラメーターです: {key}")
            return self._mutated_locked(writer)

    def apply_proto_patch(self, patch: pb.ParamsPatch, writer: str) -> pb.StateSnapshot:
        data: dict = {}
        for proto_name, json_name in PATCH_TO_PARAM.items():
            if patch.HasField(proto_name):
                data[json_name] = getattr(patch, proto_name)
        if not data:
            return self.snapshot()
        return self.apply_patch(data, writer)

    def set_layer_mode(self, on: bool, writer: str) -> pb.StateSnapshot:
        with self._lock:
            self._layer_mode_on = bool(on)
            return self._mutated_locked(writer)

    def set_emotion(self, emotion: str, emotion_w, writer: str) -> pb.StateSnapshot:
        patch = {"emotion": check_emotion(emotion)}
        if emotion_w is not None:
            patch["emotionW"] = clamp01(emotion_w, "emotionW")
        return self.apply_patch(patch, writer)

    def trigger_gesture(self, name: str, writer: str) -> pb.StateSnapshot:
        if name not in GESTURES:
            raise invalid_param(f"未知の仕草です: {name!r}")
        with self._lock:
            if not self._layer_mode_on:
                raise ApiError("layer_mode_off", "ライブミックスがオフです", 409, "FAILED_PRECONDITION")
            if self._viewer_streams <= 0:
                raise ApiError("viewer_not_connected", "ビューアが接続していません", 503, "UNAVAILABLE")
            # 再生中の発火はキューに積まず即切り替え（§2.3）
            self._active_gesture = name
            self._gesture_phase = "in"
            self._gesture_started_at = time.monotonic()
            snap = self._mutated_locked(writer)
            log.info("gesture triggered: %s by %s (seq=%d)", name, writer, snap.seq)
            return snap

    # ---------- ビューアからの報告 ----------
    def report_params(self, patch: pb.ParamsPatch, layer_mode_on: bool) -> int:
        with self._lock:
            changed = False
            for proto_name, json_name in PATCH_TO_PARAM.items():
                if patch.HasField(proto_name):
                    value = getattr(patch, proto_name)
                    if json_name in FLOAT_KEYS or json_name == "base":
                        value = clamp01(value, json_name)
                    elif json_name == "emotion":
                        value = check_emotion(value)
                    if self._params[json_name] != value:
                        self._params[json_name] = value
                        changed = True
            if self._layer_mode_on != bool(layer_mode_on):
                self._layer_mode_on = bool(layer_mode_on)
                changed = True
            if changed:
                snap = self._mutated_locked("viewer")
                return snap.seq
            return self._seq

    def report_playback(self, active_gesture: str, gesture_phase: str, building: bool) -> int:
        finished_name = ""
        with self._lock:
            prev = self._active_gesture
            self._building = bool(building)
            if active_gesture:
                self._active_gesture = active_gesture
                self._gesture_phase = gesture_phase or "play"
            else:
                if prev:
                    finished_name = prev
                self._active_gesture = ""
                self._gesture_phase = "idle"
            snap = self._mutated_locked("viewer")
            if finished_name:
                self._last_gesture_finished = (finished_name, now_ms())
                self._broadcast_locked(pb.StateEvent(finished=pb.GestureFinished(name=finished_name)))
                log.info("gesture finished: %s", finished_name)
            return snap.seq

    # ---------- ウォッチドッグ ----------
    def _watchdog_loop(self) -> None:
        """仕草がビューア報告なしに残り続ける場合の自動クリア（安全弁）。"""
        while not self._stop.wait(2.0):
            finished_name = ""
            with self._lock:
                if (
                    self._active_gesture
                    and self._gesture_started_at
                    and time.monotonic() - self._gesture_started_at > 30.0
                ):
                    finished_name = self._active_gesture
                    self._active_gesture = ""
                    self._gesture_phase = "idle"
                    self._mutated_locked("server")
            if finished_name:
                with self._lock:
                    self._last_gesture_finished = (finished_name, now_ms())
                    self._broadcast_locked(pb.StateEvent(finished=pb.GestureFinished(name=finished_name)))
                log.warning("gesture auto-cleared by watchdog: %s", finished_name)

    def close(self) -> None:
        self._stop.set()
