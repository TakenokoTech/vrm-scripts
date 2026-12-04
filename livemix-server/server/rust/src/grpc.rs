//! ネイティブ gRPC（LiveMixViewer / LiveMixController）と、gRPC-Web と共用する購読ストリーム。
use std::pin::Pin;
use std::time::Duration;

use futures_core::Stream;
use tokio::sync::oneshot;
use tokio::time::{interval_at, Instant, MissedTickBehavior};
use tonic::{Request, Response, Status, Streaming};
use tracing::{error, info};

use crate::pb;
use crate::pb::state_event::Payload;
use crate::store::{now_ms, state_event, ApiError, SharedStore, Writer};

type BoxStream<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send + 'static>>;

fn ev(p: Payload) -> pb::StateEvent {
    pb::StateEvent { payload: Some(p) }
}

/// SubscribeState 本体。native / gRPC-Web 共通。初回は完全スナップショット、
/// 以後は変更イベントと 10 秒周期の ServerPing。Drop で購読解除と接続数減算。
pub fn viewer_stream(store: SharedStore, session: String) -> impl Stream<Item = pb::StateEvent> + Send {
    async_stream::stream! {
        let mut sub = store.subscribe(true);
        let mut sd = store.shutdown_rx();
        info!("viewer SubscribeState open (session={})", session);
        let _log = CloseLog(session);
        yield state_event(store.snapshot());
        let mut ping = interval_at(Instant::now() + Duration::from_secs(10), Duration::from_secs(10));
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                e = sub.rx.recv() => match e {
                    Some(e) => yield e,
                    None => break,
                },
                _ = ping.tick() => yield ev(Payload::Ping(pb::ServerPing { server_time_unix_ms: now_ms() })),
                _ = sd.changed() => break,
            }
        }
    }
}

struct CloseLog(String);
impl Drop for CloseLog {
    fn drop(&mut self) {
        info!("viewer SubscribeState closed (session={})", self.0);
    }
}

pub struct ViewerSvc(pub SharedStore);

#[tonic::async_trait]
impl pb::live_mix_viewer_server::LiveMixViewer for ViewerSvc {
    type SubscribeStateStream = BoxStream<pb::StateEvent>;

    async fn subscribe_state(
        &self,
        req: Request<pb::SubscribeStateRequest>,
    ) -> Result<Response<Self::SubscribeStateStream>, Status> {
        let s = viewer_stream(self.0.clone(), req.into_inner().session_id);
        Ok(Response::new(Box::pin(tokio_stream::StreamExt::map(s, Ok))))
    }

    async fn report_params(&self, req: Request<pb::ReportParamsRequest>) -> Result<Response<pb::Ack>, Status> {
        let r = req.into_inner();
        let patch = r.patch.unwrap_or_default();
        let seq = self.0.report_params(&patch, r.layer_mode_on).map_err(|e| e.to_status())?;
        Ok(Response::new(pb::Ack { seq }))
    }

    async fn report_playback(&self, req: Request<pb::ReportPlaybackRequest>) -> Result<Response<pb::Ack>, Status> {
        let r = req.into_inner();
        let seq = self.0.report_playback(&r.active_gesture, &r.gesture_phase, r.building);
        Ok(Response::new(pb::Ack { seq }))
    }

    async fn heartbeat(&self, _: Request<pb::HeartbeatRequest>) -> Result<Response<pb::HeartbeatResponse>, Status> {
        Ok(Response::new(pb::HeartbeatResponse { server_time_unix_ms: now_ms() }))
    }

    async fn get_state(&self, _: Request<pb::GetStateRequest>) -> Result<Response<pb::StateSnapshot>, Status> {
        Ok(Response::new(self.0.snapshot()))
    }
}

pub struct ControllerSvc(pub SharedStore);

fn error_event(e: &ApiError) -> pb::StateEvent {
    ev(Payload::Error(pb::ErrorEvent { code: e.code.to_string(), message: e.message.clone() }))
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[tonic::async_trait]
impl pb::live_mix_controller_server::LiveMixController for ControllerSvc {
    type ControlStream = BoxStream<pb::StateEvent>;

    async fn control(&self, req: Request<Streaming<pb::ControlRequest>>) -> Result<Response<Self::ControlStream>, Status> {
        let store = self.0.clone();
        let mut inbound = req.into_inner();
        let out = async_stream::stream! {
            let mut sub = store.subscribe(false);
            let mut sd = store.shutdown_rx();
            info!("controller Control open");
            let _log = CloseCtl;
            let tx = sub.tx.clone();
            let (done_tx, mut done_rx) = oneshot::channel::<()>();
            let st = store.clone();
            let _reader = AbortOnDrop(tokio::spawn(async move {
                loop {
                    let msg = match inbound.message().await {
                        Ok(Some(m)) => m,
                        Ok(None) => break,
                        Err(e) => {
                            info!("controller Control request stream ended: {}", e.code());
                            break;
                        }
                    };
                    use pb::control_request::Payload as P;
                    // Pong / Resync / Error はこのストリーム専用 FIFO へ順序どおり（満杯ならバックプレッシャ）
                    let reply: Option<pb::StateEvent> = match msg.payload {
                        Some(P::SetParams(p)) => match st.apply_proto_patch(&p, Writer::Controller) {
                            Ok(_) => None,
                            Err(e) => Some(error_event(&e)),
                        },
                        Some(P::Trigger(t)) => match st.trigger_gesture(&t.name, Writer::Controller) {
                            Ok(_) => None,
                            Err(e) => Some(error_event(&e)),
                        },
                        Some(P::Ping(p)) => Some(ev(Payload::Pong(pb::Pong {
                            client_time_unix_ms: p.client_time_unix_ms,
                            server_time_unix_ms: now_ms(),
                        }))),
                        Some(P::Resync(_)) => Some(state_event(st.snapshot())),
                        None => None,
                    };
                    if let Some(r) = reply {
                        if tx.send(r).await.is_err() {
                            return;
                        }
                    }
                }
                let _ = done_tx.send(());
            }));
            yield Ok(state_event(store.snapshot()));
            loop {
                tokio::select! {
                    e = sub.rx.recv() => match e {
                        Some(e) => yield Ok(e),
                        None => break,
                    },
                    _ = &mut done_rx => {
                        while let Ok(e) = sub.rx.try_recv() { yield Ok(e); }
                        break;
                    }
                    _ = sd.changed() => break,
                }
            }
        };
        Ok(Response::new(Box::pin(out)))
    }

    async fn get_state(&self, _: Request<pb::GetStateRequest>) -> Result<Response<pb::StateSnapshot>, Status> {
        Ok(Response::new(self.0.snapshot()))
    }

    async fn trigger_gesture(&self, req: Request<pb::TriggerGestureRequest>) -> Result<Response<pb::TriggerGestureResponse>, Status> {
        let snap = self.0.trigger_gesture(&req.into_inner().name, Writer::Controller).map_err(|e| e.to_status())?;
        Ok(Response::new(pb::TriggerGestureResponse { accepted: true, seq: snap.seq }))
    }

    async fn set_emotion(&self, req: Request<pb::SetEmotionRequest>) -> Result<Response<pb::StateSnapshot>, Status> {
        let r = req.into_inner();
        let snap = self.0.set_emotion(&r.emotion, Some(r.emotion_w), Writer::Controller).map_err(|e| e.to_status())?;
        Ok(Response::new(snap))
    }
}

struct CloseCtl;
impl Drop for CloseCtl {
    fn drop(&mut self) {
        info!("controller Control closed");
    }
}

/// 全 RPC 共通のメタデータ認証（完全一致）。
pub fn auth(token: &str) -> impl FnMut(Request<()>) -> Result<Request<()>, Status> + Clone {
    let expected = format!("Bearer {token}");
    move |req: Request<()>| match req.metadata().get("authorization").and_then(|v| v.to_str().ok()) {
        Some(v) if v == expected => Ok(req),
        _ => Err(Status::unauthenticated("invalid or missing token")),
    }
}

pub async fn serve<I, IO>(
    store: SharedStore,
    token: &str,
    incoming: I,
    shutdown: impl std::future::Future<Output = ()>,
) where
    I: Stream<Item = std::io::Result<IO>> + Send + 'static,
    IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + tonic::transport::server::Connected + Unpin + Send + 'static,
{
    use pb::live_mix_controller_server::LiveMixControllerServer;
    use pb::live_mix_viewer_server::LiveMixViewerServer;
    let r = tonic::transport::Server::builder()
        .add_service(LiveMixViewerServer::with_interceptor(ViewerSvc(store.clone()), auth(token)))
        .add_service(LiveMixControllerServer::with_interceptor(ControllerSvc(store), auth(token)))
        .serve_with_incoming_shutdown(incoming, shutdown)
        .await;
    if let Err(e) = r {
        error!("gRPC server error: {e}");
    }
}
