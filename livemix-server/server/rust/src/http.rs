//! HTTP：REST、gRPC-Web（自前フレーミング）、検証用ビューア配信。ルーティングは手書きで、
//! 検証順序（認証とルート判定の先後）を現行実装どおりに保つ。
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method, Response};
use bytes::{BufMut, Bytes, BytesMut};
use prost::Message;
use serde_json::{json, Map, Value};
use tokio_stream::StreamExt;

use crate::grpc::viewer_stream;
use crate::pb;
use crate::store::{now_ms, ApiError, SharedStore, Writer};

pub struct App {
    pub store: SharedStore,
    pub token: String,
    pub web_root: PathBuf,
}

const VIEWER_PREFIX: &str = "/livemix.v1.LiveMixViewer/";
const MAX_BODY: usize = 16 << 20;

pub fn router(app: Arc<App>) -> axum::Router {
    axum::Router::new().fallback(handle).with_state(app)
}

fn authed(app: &App, h: &HeaderMap) -> bool {
    h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) == Some(format!("Bearer {}", app.token).as_str())
}

fn writer(h: &HeaderMap) -> Writer {
    if h.get("x-livemix-writer").and_then(|v| v.to_str().ok()) == Some("mcp") { Writer::Mcp } else { Writer::Rest }
}

fn json_resp(status: u16, v: &Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .body(Body::from(serde_json::to_vec(v).unwrap()))
        .unwrap()
}

fn err_json(code: &str, message: &str, status: u16) -> Response<Body> {
    json_resp(status, &json!({"error": {"code": code, "message": message}}))
}

fn api_err(e: &ApiError) -> Response<Body> {
    err_json(e.code, &e.message, e.http)
}

fn unauthorized() -> Response<Body> {
    err_json("unauthorized", "トークンが不正です", 401)
}

fn not_found(path: &str) -> Response<Body> {
    err_json("not_found", path, 404)
}

fn unquote(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit() {
                let v = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap(), 16).unwrap();
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn quote(s: &str) -> String {
    let mut out = String::new();
    for &c in s.as_bytes() {
        if c.is_ascii_alphanumeric() || b"_.-~".contains(&c) {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}

async fn read_json(body: Body) -> Result<Map<String, Value>, ApiError> {
    let raw = to_bytes(body, MAX_BODY).await.map_err(|_| ApiError::invalid("JSON の解析に失敗しました"))?;
    if raw.is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_slice::<Value>(&raw) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Err(ApiError::invalid("JSON オブジェクトが必要です")),
        Err(_) => Err(ApiError::invalid("JSON の解析に失敗しました")),
    }
}

fn cors(b: axum::http::response::Builder, req_h: &HeaderMap) -> axum::http::response::Builder {
    let origin = req_h.get(header::ORIGIN).and_then(|v| v.to_str().ok()).unwrap_or("");
    let mut b = b;
    if origin.starts_with("http://127.0.0.1") || origin.starts_with("http://localhost") {
        b = b.header("Access-Control-Allow-Origin", origin).header("Vary", "Origin");
    }
    b.header("Access-Control-Allow-Headers", "Authorization, Content-Type, X-Grpc-Web, X-User-Agent, X-Livemix-Writer")
        .header("Access-Control-Allow-Methods", "GET, POST, PUT, OPTIONS")
        .header("Access-Control-Expose-Headers", "Grpc-Status, Grpc-Message")
}

async fn handle(State(app): State<Arc<App>>, req: Request) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let path = parts.uri.path().to_string();
    let h = &parts.headers;
    match parts.method {
        Method::OPTIONS => cors(Response::builder().status(204), h)
            .header(header::CONTENT_LENGTH, "0")
            .body(Body::empty())
            .unwrap(),
        Method::GET => get(&app, &path, h),
        Method::POST => post(&app, &path, h, body).await,
        Method::PUT => put(&app, &path, h, body).await,
        _ => not_found(&path),
    }
}

fn get(app: &App, path: &str, h: &HeaderMap) -> Response<Body> {
    match path {
        "/healthz" => json_resp(200, &json!({"ok": true, "time": now_ms()})),
        "/api/v1/state" => {
            if !authed(app, h) {
                return unauthorized();
            }
            json_resp(200, &app.store.snapshot_json())
        }
        "/test/config.js" => {
            let cfg = json!({"token": app.token, "grpcWebPath": "/livemix.v1.LiveMixViewer"});
            let body = format!("window.LIVEMIX_CONFIG={};", serde_json::to_string(&cfg).unwrap());
            Response::builder()
                .header(header::CONTENT_TYPE, "application/javascript")
                .body(Body::from(body))
                .unwrap()
        }
        "/" => Response::builder()
            .status(302)
            .header(header::LOCATION, "/test/")
            .header(header::CONTENT_LENGTH, "0")
            .body(Body::empty())
            .unwrap(),
        p if p.starts_with("/test/") => serve_static(app, &p["/test/".len()..]),
        p => not_found(p),
    }
}

fn mime(path: &std::path::Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" | "map" => "application/json",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "ico" => "image/vnd.microsoft.icon",
        "wasm" => "application/wasm",
        "txt" => "text/plain",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        _ => "application/octet-stream",
    }
}

fn serve_static(app: &App, rel: &str) -> Response<Body> {
    let rel = unquote(rel);
    let rel = if rel.is_empty() || rel == "/" { "index.html".to_string() } else { rel };
    let root = match app.web_root.canonicalize() {
        Ok(r) => r,
        Err(_) => return not_found(&rel),
    };
    let target = match root.join(rel.trim_start_matches('/')).canonicalize() {
        Ok(t) if t.starts_with(&root) && t.is_file() => t,
        _ => return not_found(&rel),
    };
    match std::fs::read(&target) {
        Ok(data) => Response::builder()
            .header(header::CONTENT_TYPE, mime(&target))
            .body(Body::from(data))
            .unwrap(),
        Err(_) => not_found(&rel),
    }
}

async fn post(app: &Arc<App>, path: &str, h: &HeaderMap, body: Body) -> Response<Body> {
    if let Some(_) = path.strip_prefix(VIEWER_PREFIX) {
        let method = path.rsplit('/').next().unwrap_or("");
        return grpc_web(app, method, h, body).await;
    }
    if let Some(name) = path.strip_prefix("/api/v1/gestures/") {
        if !authed(app, h) {
            return unauthorized();
        }
        return match app.store.trigger_gesture(&unquote(name), writer(h)) {
            Ok(s) => json_resp(200, &json!({"accepted": true, "seq": s.seq})),
            Err(e) => api_err(&e),
        };
    }
    if path == "/api/v1/layer-mode" {
        if !authed(app, h) {
            return unauthorized();
        }
        let data = match read_json(body).await {
            Ok(d) => d,
            Err(e) => return api_err(&e),
        };
        let Some(on) = data.get("on").and_then(Value::as_bool) else {
            return api_err(&ApiError::invalid("on は真偽値で指定してください"));
        };
        let s = app.store.set_layer_mode(on, writer(h));
        return json_resp(200, &json!({"layerModeOn": s.layer_mode_on, "seq": s.seq}));
    }
    not_found(path)
}

async fn put(app: &Arc<App>, path: &str, h: &HeaderMap, body: Body) -> Response<Body> {
    if !authed(app, h) {
        return unauthorized();
    }
    match path {
        "/api/v1/params" => {
            let r = async {
                let data = read_json(body).await?;
                let patch = crate::store::Patch::from_json(&data)?;
                app.store.apply_patch(&patch, writer(h));
                Ok::<_, ApiError>(())
            }
            .await;
            match r {
                Ok(()) => json_resp(200, &app.store.snapshot_json()),
                Err(e) => api_err(&e),
            }
        }
        "/api/v1/emotion" => {
            let r = async {
                let data = read_json(body).await?;
                let Some(emotion) = data.get("emotion") else {
                    return Err(ApiError::invalid("emotion が必要です"));
                };
                let Some(emotion) = emotion.as_str() else {
                    return Err(ApiError::invalid("emotion は文字列で指定してください"));
                };
                let w = match data.get("emotionW") {
                    None | Some(Value::Null) => None,
                    Some(v) => match v.as_f64() {
                        Some(f) if !f.is_nan() => Some(f.clamp(0.0, 1.0) as f32),
                        _ => return Err(ApiError::invalid("emotionW は数値で指定してください")),
                    },
                };
                app.store.set_emotion(emotion, w, writer(h))?;
                Ok(())
            }
            .await;
            match r {
                Ok(()) => json_resp(200, &app.store.snapshot_json()),
                Err(e) => api_err(&e),
            }
        }
        p => not_found(p),
    }
}

// ---------- gRPC-Web ----------

fn frame(payload: &[u8], flag: u8) -> Bytes {
    let mut b = BytesMut::with_capacity(5 + payload.len());
    b.put_u8(flag);
    b.put_u32(payload.len() as u32);
    b.put_slice(payload);
    b.freeze()
}

fn trailer(status: i32, msg: &str) -> Bytes {
    let mut t = format!("grpc-status: {status}\r\n");
    if !msg.is_empty() {
        t.push_str(&format!("grpc-message: {}\r\n", quote(msg)));
    }
    frame(t.as_bytes(), 0x80)
}

fn first_frame(body: &[u8]) -> Option<&[u8]> {
    if body.len() < 5 {
        return None;
    }
    let len = u32::from_be_bytes([body[1], body[2], body[3], body[4]]) as usize;
    Some(&body[5..(5 + len).min(body.len())])
}

fn web_resp(h: &HeaderMap, body: Body) -> Response<Body> {
    cors(Response::builder().status(200), h)
        .header(header::CONTENT_TYPE, "application/grpc-web+proto")
        .body(body)
        .unwrap()
}

fn web_trailer_only(h: &HeaderMap, status: i32, msg: &str) -> Response<Body> {
    web_resp(h, Body::from(trailer(status, msg)))
}

async fn grpc_web(app: &Arc<App>, method: &str, h: &HeaderMap, body: Body) -> Response<Body> {
    if !["SubscribeState", "ReportParams", "ReportPlayback", "Heartbeat", "GetState"].contains(&method) {
        return Response::builder().status(404).header(header::CONTENT_LENGTH, "0").body(Body::empty()).unwrap();
    }
    let raw = to_bytes(body, MAX_BODY).await.unwrap_or_default();
    if !authed(app, h) {
        return web_trailer_only(h, 16, "invalid or missing token");
    }
    let payload = first_frame(&raw).unwrap_or(&[]);
    let bad = || web_trailer_only(h, 3, "invalid request");
    let ok = |m: Vec<u8>| web_resp(h, Body::from([frame(&m, 0), trailer(0, "")].concat()));
    match method {
        "SubscribeState" => {
            let Ok(r) = pb::SubscribeStateRequest::decode(payload) else { return bad() };
            let s = viewer_stream(app.store.clone(), r.session_id)
                .map(|e| Ok::<_, std::convert::Infallible>(frame(&e.encode_to_vec(), 0)));
            web_resp(h, Body::from_stream(s))
        }
        "ReportParams" => {
            let Ok(r) = pb::ReportParamsRequest::decode(payload) else { return bad() };
            match app.store.report_params(&r.patch.unwrap_or_default(), r.layer_mode_on) {
                Ok(seq) => ok(pb::Ack { seq }.encode_to_vec()),
                Err(e) => web_trailer_only(h, e.grpc_status(), &e.message),
            }
        }
        "ReportPlayback" => {
            let Ok(r) = pb::ReportPlaybackRequest::decode(payload) else { return bad() };
            ok(pb::Ack { seq: app.store.report_playback(&r.active_gesture, &r.gesture_phase, r.building) }.encode_to_vec())
        }
        "Heartbeat" => {
            if pb::HeartbeatRequest::decode(payload).is_err() {
                return bad();
            }
            ok(pb::HeartbeatResponse { server_time_unix_ms: now_ms() }.encode_to_vec())
        }
        _ => {
            if pb::GetStateRequest::decode(payload).is_err() {
                return bad();
            }
            ok(app.store.snapshot().encode_to_vec())
        }
    }
}
