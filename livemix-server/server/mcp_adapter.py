"""MCP アダプタ（仕様 §5）：REST を正とし、MCP はその薄い言い換え層。

stdio の JSON-RPC で MCP ツールを提供し、実体はすべて REST 呼び出し
（X-Livemix-Writer: mcp ヘッダ付き → サーバの lastWriter に "mcp" と記録される）。
使い方： .venv/bin/python mcp_adapter.py   （MCP クライアントから stdio で起動）
"""
from __future__ import annotations

import json
import os
import sys
import time
import urllib.request
import urllib.error
from pathlib import Path

SERVER_DIR = Path(__file__).resolve().parent
BASE = os.environ.get("LIVEMIX_BASE", "http://127.0.0.1:18080")


def load_token() -> str:
    token = os.environ.get("LIVEMIX_TOKEN", "").strip()
    if token:
        return token
    return (SERVER_DIR / "token.txt").read_text().strip()


TOKEN = load_token()

TOOLS = [
    {
        "name": "trigger_gesture",
        "description": "仕草を1回再生する。仕草は約2〜4秒で終わり、再生中は待機モーションに重なる。name は wave（手を振る）/ nod（頷き）/ clap（拍手）。",
        "inputSchema": {
            "type": "object",
            "properties": {"name": {"type": "string", "enum": ["wave", "nod", "clap"]}},
            "required": ["name"],
        },
    },
    {
        "name": "set_emotion",
        "description": "表情（感情）を設定する。感情は仕草と独立に重なり、解除するまで続く。strength は強さ 0.0〜1.0（省略時 0.8）。none で解除。",
        "inputSchema": {
            "type": "object",
            "properties": {
                "emotion": {"type": "string", "enum": ["none", "happy", "angry", "sad", "relaxed", "surprised"]},
                "strength": {"type": "number", "minimum": 0.0, "maximum": 1.0},
            },
            "required": ["emotion"],
        },
    },
    {
        "name": "set_breath",
        "description": "呼吸（待機中の胸の上下）のオンオフと強さを設定する。",
        "inputSchema": {
            "type": "object",
            "properties": {
                "on": {"type": "boolean"},
                "strength": {"type": "number", "minimum": 0.0, "maximum": 1.0},
            },
            "required": ["on"],
        },
    },
    {
        "name": "set_base_strength",
        "description": "土台の待機モーション（体重移動）の強さ 0.0〜1.0 を設定する。0 で静止に近づく。",
        "inputSchema": {
            "type": "object",
            "properties": {"strength": {"type": "number", "minimum": 0.0, "maximum": 1.0}},
            "required": ["strength"],
        },
    },
    {
        "name": "set_layer_mode",
        "description": "ライブミックス（モーションの重ね合わせ機能）自体のオンオフを切り替える。仕草の発火にはオンが必要。",
        "inputSchema": {
            "type": "object",
            "properties": {"on": {"type": "boolean"}},
            "required": ["on"],
        },
    },
    {
        "name": "get_state",
        "description": "現在の状態（レイヤーのオンオフ、パラメーター、再生中の仕草、感情、ビューア接続有無）を返す。",
        "inputSchema": {"type": "object", "properties": {}},
    },
    {
        "name": "wait_gesture_finished",
        "description": "再生中の仕草が終わるまで待つ。「仕草が終わってから次を言う」等の演出同期に使う。timeout_sec 省略時は10秒。",
        "inputSchema": {
            "type": "object",
            "properties": {"timeout_sec": {"type": "number", "minimum": 0, "maximum": 60}},
        },
    },
]


def rest(method: str, path: str, body: dict | None = None) -> tuple[int, dict]:
    req = urllib.request.Request(BASE + path, method=method)
    req.add_header("Authorization", f"Bearer {TOKEN}")
    req.add_header("X-Livemix-Writer", "mcp")
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        req.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(req, data=data, timeout=10) as resp:
            return resp.status, json.loads(resp.read().decode())
    except urllib.error.HTTPError as e:
        try:
            return e.code, json.loads(e.read().decode())
        except Exception:
            return e.code, {}


def summarize(state: dict) -> dict:
    return {
        "layerModeOn": state.get("layerModeOn"),
        "params": state.get("params"),
        "activeGesture": state.get("activeGesture"),
        "gesturePhase": state.get("gesturePhase"),
        "viewerConnected": state.get("viewerConnected"),
    }


def call_tool(name: str, args: dict) -> tuple[dict, bool]:
    """(結果オブジェクト, isError) を返す。"""
    if name == "trigger_gesture":
        st, body = rest("POST", f"/api/v1/gestures/{args.get('name', '')}")
        if st == 200:
            return {"accepted": True, "activeGesture": args.get("name")}, False
        return {"accepted": False, "error": body.get("error", body)}, True
    if name == "set_emotion":
        st, body = rest("PUT", "/api/v1/emotion",
                        {"emotion": args.get("emotion"), "emotionW": args.get("strength", 0.8)})
        return (summarize(body), False) if st == 200 else ({"error": body.get("error", body)}, True)
    if name == "set_breath":
        patch = {"breathOn": bool(args.get("on"))}
        if "strength" in args:
            patch["breath"] = args["strength"]
        st, body = rest("PUT", "/api/v1/params", patch)
        return (summarize(body), False) if st == 200 else ({"error": body.get("error", body)}, True)
    if name == "set_base_strength":
        st, body = rest("PUT", "/api/v1/params", {"base": args.get("strength")})
        return (summarize(body), False) if st == 200 else ({"error": body.get("error", body)}, True)
    if name == "set_layer_mode":
        st, body = rest("POST", "/api/v1/layer-mode", {"on": bool(args.get("on"))})
        return ({"layerModeOn": body.get("layerModeOn")}, False) if st == 200 else ({"error": body.get("error", body)}, True)
    if name == "get_state":
        st, body = rest("GET", "/api/v1/state")
        return (summarize(body), False) if st == 200 else ({"error": body.get("error", body)}, True)
    if name == "wait_gesture_finished":
        timeout = float(args.get("timeout_sec", 10))
        deadline = time.time() + timeout
        seen_name = None
        # 出現を最大2秒待ってから、消えるまで待つ
        appear_deadline = min(deadline, time.time() + 2.0)
        while time.time() < appear_deadline:
            _, body = rest("GET", "/api/v1/state")
            if body.get("activeGesture"):
                seen_name = body["activeGesture"]
                break
            time.sleep(0.25)
        while seen_name and time.time() < deadline:
            _, body = rest("GET", "/api/v1/state")
            if not body.get("activeGesture"):
                return {"finished": True, "name": seen_name}, False
            time.sleep(0.25)
        if seen_name:
            return {"finished": False, "name": seen_name}, False
        return {"finished": True, "name": None}, False
    return {"error": {"code": "unknown_tool", "message": name}}, True


def handle(msg: dict) -> dict | None:
    method = msg.get("method", "")
    msg_id = msg.get("id")
    if method == "initialize":
        return {"jsonrpc": "2.0", "id": msg_id, "result": {
            "protocolVersion": "2024-11-05",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "livemix-mcp-adapter", "version": "0.1.0"},
        }}
    if method == "ping":
        return {"jsonrpc": "2.0", "id": msg_id, "result": {}}
    if method == "tools/list":
        return {"jsonrpc": "2.0", "id": msg_id, "result": {"tools": TOOLS}}
    if method == "tools/call":
        params = msg.get("params") or {}
        result, is_error = call_tool(params.get("name", ""), params.get("arguments") or {})
        return {"jsonrpc": "2.0", "id": msg_id, "result": {
            "content": [{"type": "text", "text": json.dumps(result, ensure_ascii=False)}],
            "isError": is_error,
        }}
    if msg_id is not None:
        return {"jsonrpc": "2.0", "id": msg_id,
                "error": {"code": -32601, "message": f"method not found: {method}"}}
    return None  # notification


def main() -> None:
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except Exception:
            continue
        resp = handle(msg)
        if resp is not None:
            sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
            sys.stdout.flush()


if __name__ == "__main__":
    main()
