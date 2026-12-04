//! 状態の正本。全経路（gRPC / gRPC-Web / REST / MCP 経由 REST）が共有する。
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};
use tokio::sync::{mpsc, watch};
use tracing::{info, warn};

use crate::pb;

pub const QUEUE_CAP: usize = 512;
const EMOTIONS: [&str; 6] = ["", "happy", "angry", "sad", "relaxed", "surprised"];
const GESTURES: [&str; 3] = ["wave", "nod", "clap"];

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct ApiError {
    pub code: &'static str,
    pub message: String,
    pub http: u16,
}

impl ApiError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self { code: "invalid_param", message: message.into(), http: 400 }
    }
    pub fn grpc_code(&self) -> tonic::Code {
        match self.code {
            "invalid_param" => tonic::Code::InvalidArgument,
            "layer_mode_off" => tonic::Code::FailedPrecondition,
            "viewer_not_connected" => tonic::Code::Unavailable,
            _ => tonic::Code::Internal,
        }
    }
    pub fn grpc_status(&self) -> i32 {
        self.grpc_code() as i32
    }
    pub fn to_status(&self) -> tonic::Status {
        tonic::Status::new(self.grpc_code(), self.message.clone())
    }
}

#[derive(Clone, Copy)]
pub enum Writer {
    Server,
    Controller,
    Rest,
    Mcp,
    Viewer,
}

impl Writer {
    fn as_str(self) -> &'static str {
        match self {
            Writer::Server => "server",
            Writer::Controller => "controller",
            Writer::Rest => "rest",
            Writer::Mcp => "mcp",
            Writer::Viewer => "viewer",
        }
    }
}

/// 検証済みの部分更新。None は「変更しない」。
#[derive(Default, Debug, Clone)]
pub struct Patch {
    pub base: Option<f32>,
    pub breath_on: Option<bool>,
    pub breath: Option<f32>,
    pub gesture: Option<f32>,
    pub emotion: Option<String>,
    pub emotion_w: Option<f32>,
}

fn clamp_f64(v: f64, name: &str) -> Result<f32, ApiError> {
    if v.is_nan() {
        return Err(ApiError::invalid(format!("{name} が不正です")));
    }
    Ok(v.clamp(0.0, 1.0) as f32)
}

fn clamp_f32(v: f32, name: &str) -> Result<f32, ApiError> {
    if v.is_nan() {
        return Err(ApiError::invalid(format!("{name} が不正です")));
    }
    Ok(v.clamp(0.0, 1.0))
}

pub fn check_emotion(v: &str) -> Result<String, ApiError> {
    let v = if v == "none" { "" } else { v };
    if EMOTIONS.contains(&v) {
        Ok(v.to_string())
    } else {
        Err(ApiError::invalid(format!("emotion が不正です: '{v}'")))
    }
}

impl Patch {
    /// JSON 名のオブジェクトから。入力順に検証し、最初のエラーを返す。
    pub fn from_json(map: &Map<String, Value>) -> Result<Patch, ApiError> {
        let mut p = Patch::default();
        for (k, v) in map {
            let num = |name: &str| -> Result<f32, ApiError> {
                match v.as_f64() {
                    Some(f) => clamp_f64(f, name),
                    None => Err(ApiError::invalid(format!("{name} は数値で指定してください"))),
                }
            };
            match k.as_str() {
                "base" => p.base = Some(num("base")?),
                "breath" => p.breath = Some(num("breath")?),
                "gesture" => p.gesture = Some(num("gesture")?),
                "emotionW" => p.emotion_w = Some(num("emotionW")?),
                "breathOn" => match v.as_bool() {
                    Some(b) => p.breath_on = Some(b),
                    None => return Err(ApiError::invalid("breathOn は真偽値で指定してください")),
                },
                "emotion" => match v.as_str() {
                    Some(s) => p.emotion = Some(check_emotion(s)?),
                    None => return Err(ApiError::invalid("emotion は文字列で指定してください")),
                },
                _ => return Err(ApiError::invalid(format!("未知のパラメーターです: {k}"))),
            }
        }
        Ok(p)
    }

    pub fn from_proto(m: &pb::ParamsPatch) -> Result<Patch, ApiError> {
        Ok(Patch {
            base: m.base.map(|v| clamp_f32(v, "base")).transpose()?,
            breath_on: m.breath_on,
            breath: m.breath.map(|v| clamp_f32(v, "breath")).transpose()?,
            gesture: m.gesture.map(|v| clamp_f32(v, "gesture")).transpose()?,
            emotion: m.emotion.as_deref().map(check_emotion).transpose()?,
            emotion_w: m.emotion_w.map(|v| clamp_f32(v, "emotionW")).transpose()?,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.base.is_none()
            && self.breath_on.is_none()
            && self.breath.is_none()
            && self.gesture.is_none()
            && self.emotion.is_none()
            && self.emotion_w.is_none()
    }
}

struct Inner {
    params: pb::Params,
    layer_mode_on: bool,
    building: bool,
    active_gesture: String,
    gesture_phase: String,
    gesture_started: Option<Instant>,
    last_writer: &'static str,
    seq: u64,
    updated_at: i64,
    subs: Vec<(u64, mpsc::Sender<pb::StateEvent>)>,
    next_sub: u64,
    viewer_streams: usize,
}

impl Inner {
    fn snapshot(&self) -> pb::StateSnapshot {
        pb::StateSnapshot {
            seq: self.seq,
            params: Some(self.params.clone()),
            layer_mode_on: self.layer_mode_on,
            building: self.building,
            active_gesture: self.active_gesture.clone(),
            gesture_phase: self.gesture_phase.clone(),
            last_writer: self.last_writer.to_string(),
            updated_at_unix_ms: self.updated_at,
        }
    }

    fn broadcast(&self, ev: pb::StateEvent) {
        for (_, tx) in &self.subs {
            if let Err(mpsc::error::TrySendError::Full(_)) = tx.try_send(ev.clone()) {
                warn!("subscriber queue full; dropping event");
            }
        }
    }

    fn mutated(&mut self, writer: Writer) -> pb::StateSnapshot {
        self.seq += 1;
        self.last_writer = writer.as_str();
        self.updated_at = now_ms();
        let snap = self.snapshot();
        self.broadcast(state_event(snap.clone()));
        snap
    }

    fn finished(&self, name: String) {
        self.broadcast(pb::StateEvent {
            payload: Some(pb::state_event::Payload::Finished(pb::GestureFinished { name })),
        });
    }

    fn apply(&mut self, p: &Patch) {
        let q = &mut self.params;
        if let Some(v) = p.base { q.base = v; }
        if let Some(v) = p.breath_on { q.breath_on = v; }
        if let Some(v) = p.breath { q.breath = v; }
        if let Some(v) = p.gesture { q.gesture = v; }
        if let Some(v) = &p.emotion { q.emotion = v.clone(); }
        if let Some(v) = p.emotion_w { q.emotion_w = v; }
    }

    fn differs(&self, p: &Patch) -> bool {
        let q = &self.params;
        p.base.is_some_and(|v| v != q.base)
            || p.breath_on.is_some_and(|v| v != q.breath_on)
            || p.breath.is_some_and(|v| v != q.breath)
            || p.gesture.is_some_and(|v| v != q.gesture)
            || p.emotion.as_ref().is_some_and(|v| *v != q.emotion)
            || p.emotion_w.is_some_and(|v| v != q.emotion_w)
    }
}

pub fn state_event(s: pb::StateSnapshot) -> pb::StateEvent {
    pb::StateEvent { payload: Some(pb::state_event::Payload::State(s)) }
}

pub struct Store {
    inner: Mutex<Inner>,
    shutdown: watch::Sender<bool>,
}

pub type SharedStore = Arc<Store>;

/// 購読。Drop で購読解除（ビューア購読なら接続数の減算）をちょうど 1 回行う。
pub struct Subscription {
    pub rx: mpsc::Receiver<pb::StateEvent>,
    pub tx: mpsc::Sender<pb::StateEvent>,
    store: SharedStore,
    id: u64,
    viewer: bool,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut g = self.store.inner.lock().unwrap();
        g.subs.retain(|(i, _)| *i != self.id);
        if self.viewer {
            g.viewer_streams = g.viewer_streams.saturating_sub(1);
        }
    }
}

impl Store {
    pub fn new() -> SharedStore {
        let (shutdown, _) = watch::channel(false);
        Arc::new(Store {
            inner: Mutex::new(Inner {
                params: pb::Params {
                    base: 1.0,
                    breath_on: true,
                    breath: 0.35,
                    gesture: 0.85,
                    emotion: String::new(),
                    emotion_w: 0.8,
                },
                layer_mode_on: false,
                building: false,
                active_gesture: String::new(),
                gesture_phase: "idle".into(),
                gesture_started: None,
                last_writer: "server",
                seq: 0,
                updated_at: now_ms(),
                subs: Vec::new(),
                next_sub: 0,
                viewer_streams: 0,
            }),
            shutdown,
        })
    }

    pub fn shutdown_rx(&self) -> watch::Receiver<bool> {
        self.shutdown.subscribe()
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown.send(true);
    }

    pub fn subscribe(self: &Arc<Self>, viewer: bool) -> Subscription {
        let (tx, rx) = mpsc::channel(QUEUE_CAP);
        let mut g = self.inner.lock().unwrap();
        let id = g.next_sub;
        g.next_sub += 1;
        g.subs.push((id, tx.clone()));
        if viewer {
            g.viewer_streams += 1;
        }
        Subscription { rx, tx, store: self.clone(), id, viewer }
    }

    pub fn snapshot(&self) -> pb::StateSnapshot {
        self.inner.lock().unwrap().snapshot()
    }

    pub fn snapshot_json(&self) -> Value {
        let g = self.inner.lock().unwrap();
        let s = g.snapshot();
        snapshot_to_json(&s, g.viewer_streams > 0)
    }

    pub fn apply_patch(&self, p: &Patch, writer: Writer) -> pb::StateSnapshot {
        let mut g = self.inner.lock().unwrap();
        g.apply(p);
        g.mutated(writer)
    }

    /// gRPC の ParamsPatch：空なら状態も seq も変えない。
    pub fn apply_proto_patch(&self, m: &pb::ParamsPatch, writer: Writer) -> Result<pb::StateSnapshot, ApiError> {
        let p = Patch::from_proto(m)?;
        if p.is_empty() {
            return Ok(self.snapshot());
        }
        Ok(self.apply_patch(&p, writer))
    }

    pub fn set_layer_mode(&self, on: bool, writer: Writer) -> pb::StateSnapshot {
        let mut g = self.inner.lock().unwrap();
        g.layer_mode_on = on;
        g.mutated(writer)
    }

    pub fn set_emotion(&self, emotion: &str, emotion_w: Option<f32>, writer: Writer) -> Result<pb::StateSnapshot, ApiError> {
        let p = Patch {
            emotion: Some(check_emotion(emotion)?),
            emotion_w: emotion_w.map(|v| clamp_f32(v, "emotionW")).transpose()?,
            ..Default::default()
        };
        Ok(self.apply_patch(&p, writer))
    }

    pub fn trigger_gesture(&self, name: &str, writer: Writer) -> Result<pb::StateSnapshot, ApiError> {
        if !GESTURES.contains(&name) {
            return Err(ApiError::invalid(format!("未知の仕草です: '{name}'")));
        }
        let mut g = self.inner.lock().unwrap();
        if !g.layer_mode_on {
            return Err(ApiError { code: "layer_mode_off", message: "ライブミックスがオフです".into(), http: 409 });
        }
        if g.viewer_streams == 0 {
            return Err(ApiError { code: "viewer_not_connected", message: "ビューアが接続していません".into(), http: 503 });
        }
        g.active_gesture = name.to_string();
        g.gesture_phase = "in".into();
        g.gesture_started = Some(Instant::now());
        let snap = g.mutated(writer);
        info!("gesture triggered: {} by {} (seq={})", name, snap.last_writer, snap.seq);
        Ok(snap)
    }

    pub fn report_params(&self, m: &pb::ParamsPatch, layer_mode_on: bool) -> Result<u64, ApiError> {
        let p = Patch::from_proto(m)?;
        let mut g = self.inner.lock().unwrap();
        let changed = g.differs(&p) || g.layer_mode_on != layer_mode_on;
        if !changed {
            return Ok(g.seq);
        }
        g.apply(&p);
        g.layer_mode_on = layer_mode_on;
        Ok(g.mutated(Writer::Viewer).seq)
    }

    pub fn report_playback(&self, active: &str, phase: &str, building: bool) -> u64 {
        let mut g = self.inner.lock().unwrap();
        let prev = std::mem::take(&mut g.active_gesture);
        g.building = building;
        let mut finished = None;
        if !active.is_empty() {
            g.active_gesture = active.to_string();
            g.gesture_phase = if phase.is_empty() { "play".into() } else { phase.to_string() };
        } else {
            if !prev.is_empty() {
                finished = Some(prev);
            }
            g.gesture_phase = "idle".into();
        }
        let seq = g.mutated(Writer::Viewer).seq;
        if let Some(name) = finished {
            info!("gesture finished: {}", name);
            g.finished(name);
        }
        seq
    }

    /// 仕草がビューア報告なしに残り続ける場合の安全弁（2 秒周期、30 秒超で自動クリア）。
    pub async fn watchdog(self: Arc<Self>) {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut sd = self.shutdown_rx();
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = sd.changed() => return,
            }
            let mut g = self.inner.lock().unwrap();
            let expired = !g.active_gesture.is_empty()
                && g.gesture_started.is_some_and(|t| t.elapsed() > Duration::from_secs(30));
            if expired {
                let name = std::mem::take(&mut g.active_gesture);
                g.gesture_phase = "idle".into();
                g.mutated(Writer::Server);
                g.finished(name.clone());
                warn!("gesture auto-cleared by watchdog: {}", name);
            }
        }
    }
}

pub fn snapshot_to_json(s: &pb::StateSnapshot, viewer_connected: bool) -> Value {
    let p = s.params.clone().unwrap_or_default();
    json!({
        "seq": s.seq,
        "params": {
            "base": p.base as f64,
            "breathOn": p.breath_on,
            "breath": p.breath as f64,
            "gesture": p.gesture as f64,
            "emotion": p.emotion,
            "emotionW": p.emotion_w as f64,
        },
        "layerModeOn": s.layer_mode_on,
        "building": s.building,
        "activeGesture": if s.active_gesture.is_empty() { Value::Null } else { json!(s.active_gesture) },
        "gesturePhase": s.gesture_phase,
        "lastWriter": s.last_writer,
        "viewerConnected": viewer_connected,
        "updatedAt": s.updated_at_unix_ms,
    })
}
