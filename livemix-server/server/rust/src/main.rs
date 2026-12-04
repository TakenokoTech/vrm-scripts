mod grpc;
mod http;
mod mcp;
mod store;

pub mod pb {
    tonic::include_proto!("livemix.v1");
}

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tokio_stream::StreamExt;
use tracing::{info, warn};

/// サーバルート：LIVEMIX_ROOT、無ければ実行バイナリのあるディレクトリ。
fn server_root() -> PathBuf {
    if let Ok(r) = std::env::var("LIVEMIX_ROOT") {
        if !r.is_empty() {
            return PathBuf::from(r);
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn load_token(root: &Path) -> Result<String, String> {
    if let Ok(t) = std::env::var("LIVEMIX_TOKEN") {
        let t = t.trim();
        if !t.is_empty() {
            return Ok(t.to_string());
        }
    }
    match std::fs::read_to_string(root.join("token.txt")) {
        Ok(t) if !t.trim().is_empty() => Ok(t.trim().to_string()),
        _ => Err("LIVEMIX_TOKEN が未設定で token.txt もありません（start.sh を使ってください）".into()),
    }
}

fn env_port(name: &str, default: u16) -> u16 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

async fn wait_shutdown(mut rx: tokio::sync::watch::Receiver<bool>) {
    while !*rx.borrow() {
        if rx.changed().await.is_err() {
            return;
        }
    }
}

async fn run_server(root: PathBuf) -> Result<(), String> {
    let token = load_token(&root)?;
    let host = std::env::var("LIVEMIX_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let http_port = env_port("LIVEMIX_HTTP_PORT", 18080);
    let grpc_port = env_port("LIVEMIX_GRPC_PORT", 50051);

    let store = store::Store::new();
    let http_l = TcpListener::bind((host.as_str(), http_port)).await.map_err(|e| format!("HTTP bind: {e}"))?;
    let grpc_l = TcpListener::bind((host.as_str(), grpc_port)).await.map_err(|e| format!("gRPC bind: {e}"))?;
    let mut grpc_incoming: Vec<TcpListenerStream> = vec![TcpListenerStream::new(grpc_l)];
    if host == "127.0.0.1" || host == "localhost" {
        match TcpListener::bind(("::1", grpc_port)).await {
            Ok(l) => grpc_incoming.push(TcpListenerStream::new(l)),
            Err(e) => warn!("[::1]:{grpc_port} に bind できません: {e}"),
        }
    }
    let incoming = grpc_incoming.into_iter().fold(
        Box::pin(tokio_stream::empty()) as std::pin::Pin<Box<dyn tokio_stream::Stream<Item = std::io::Result<tokio::net::TcpStream>> + Send>>,
        |acc, s| Box::pin(acc.merge(s)),
    );

    info!(
        "LiveMix server up: http://{}:{} (REST+gRPC-Web+test viewer), gRPC {}:{}",
        host, http_port, host, grpc_port
    );

    let app = Arc::new(http::App { store: store.clone(), token: token.clone(), web_root: root.join("webtest") });
    let watchdog = tokio::spawn(store.clone().watchdog());
    let http_task = tokio::spawn({
        let rx = store.shutdown_rx();
        async move {
            let _ = axum::serve(http_l, http::router(app)).with_graceful_shutdown(wait_shutdown(rx)).await;
        }
    });
    let grpc_task = tokio::spawn({
        let (store, rx) = (store.clone(), store.shutdown_rx());
        async move { grpc::serve(store, &token, incoming, wait_shutdown(rx)).await }
    });

    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).map_err(|e| e.to_string())?;
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    info!("shutting down");
    store.shutdown();
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        let _ = tokio::join!(http_task, grpc_task, watchdog);
    })
    .await;
    Ok(())
}

fn main() {
    let root = server_root();
    let mode = std::env::args().nth(1);
    let result = match mode.as_deref() {
        Some("mcp-adapter") => mcp::run(&root),
        None => {
            tracing_subscriber::fmt().with_ansi(false).with_max_level(tracing::Level::INFO).init();
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())
                .and_then(|rt| rt.block_on(run_server(root)))
        }
        Some(other) => Err(format!("unknown subcommand: {other}（引数なし＝サーバ、mcp-adapter＝MCP）")),
    };
    if let Err(e) = result {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
