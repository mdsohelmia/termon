//! Termon's tools over MCP HTTP, for agents that can't take them over ACP:
//! on 127.0.0.1 only, a random port, one server per session, and only for
//! requests carrying the session's random bearer token.

use std::convert::Infallible;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::{BodyExt as _, Empty, combinators::BoxBody};
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode, header::AUTHORIZATION};
use hyper_util::rt::TokioIo;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

use crate::AgentError;

/// A running server; it stops when this is dropped.
pub struct HttpTools {
    /// `http://127.0.0.1:PORT/mcp`.
    pub url: String,
    /// 256 random bits, hex.
    pub token: String,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for HttpTools {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// Serves `tools`. Must be called on a Tokio runtime.
pub async fn serve<T>(tools: T) -> Result<HttpTools, AgentError>
where
    T: rmcp::ServerHandler + Clone + Send + Sync + 'static,
{
    let failed = |e: &dyn std::fmt::Display| {
        AgentError::Start(format!("Couldn’t offer Termon's tools: {e}"))
    };
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| failed(&e))?;
    let port = listener.local_addr().map_err(|e| failed(&e))?.port();
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| failed(&e))?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();

    let mut config = StreamableHttpServerConfig::default();
    config.json_response = true;
    let service = StreamableHttpService::new(
        move || Ok(tools.clone()),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    let expected: Arc<[u8]> = format!("Bearer {token}").into_bytes().into();
    let server = tokio::spawn(async move {
        let mut connections = tokio::task::JoinSet::new();
        loop {
            // Finished connections are let go of as new ones come.
            while connections.try_join_next().is_some() {}
            let stream = match listener.accept().await {
                Ok((stream, _)) => stream,
                // Out of file handles, say: wait, then keep serving.
                Err(error) => {
                    tracing::warn!(%error, "the agent's tool server couldn't accept");
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    continue;
                }
            };
            let (service, expected) = (service.clone(), expected.clone());
            connections.spawn(async move {
                let handle = hyper::service::service_fn(move |request: Request<Incoming>| {
                    let mut service = service.clone();
                    let allowed = request
                        .headers()
                        .get(AUTHORIZATION)
                        .is_some_and(|value| same(value.as_bytes(), &expected));
                    async move {
                        if !allowed {
                            return Ok::<_, Infallible>(unauthorized());
                        }
                        use tower_service::Service as _;
                        service.call(request).await
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), handle)
                    .await;
            });
        }
    });
    Ok(HttpTools {
        url: format!("http://127.0.0.1:{port}/mcp"),
        token,
        server,
    })
}

/// Compares without stopping at the first difference.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn unauthorized() -> Response<BoxBody<Bytes, Infallible>> {
    let mut response = Response::new(Empty::<Bytes>::new().boxed());
    *response.status_mut() = StatusCode::UNAUTHORIZED;
    response
}
