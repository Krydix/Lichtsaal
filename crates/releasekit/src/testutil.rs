//! Test fixtures: a loopback-only HTTP client and a local fixture server.

use std::sync::Arc;

use vpnnet::{HttpClient, loopback::LoopbackNet};

/// An HTTP client that can reach nothing but 127.0.0.1.
pub fn client() -> HttpClient {
    HttpClient::new(Arc::new(LoopbackNet::new()))
}

/// Serves the router on an ephemeral loopback port and returns its base URL.
pub async fn serve(router: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind fixture server");
    let addr = listener.local_addr().expect("fixture server address");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}
