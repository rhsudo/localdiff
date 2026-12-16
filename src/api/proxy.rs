use actix_web::{HttpRequest, HttpResponse, web};
use futures_util::StreamExt;

use crate::http::AppState;

/// Forward `/localdiff.v1.*` to the internal ConnectRPC server, streaming both request and response bodies.
/// Oversized requests are rejected by the internal ConnectRPC limits as Connect `RESOURCE_EXHAUSTED`.
pub async fn proxy(
    client: awc::Client,
    req: HttpRequest,
    body: web::Payload,
    state: web::Data<AppState>,
) -> HttpResponse {
    let path = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or("/");
    if !crate::api::auth::is_connect_authorized(&state.config, &req) {
        tracing::debug!(path = %req.path(), "unauthenticated Connect request rejected");
        return crate::api::auth::unauthorized_response();
    }
    let url = format!("http://{}{}", state.connect_addr, path);

    let mut forward = client.request(req.method().clone(), url).no_decompress();
    for (name, value) in req.headers() {
        if skip_header(name.as_str()) {
            continue;
        }
        forward = forward.insert_header((name.clone(), value.clone()));
    }

    let upstream = match forward.send_stream(body).await {
        Ok(resp) => resp,
        Err(err) => {
            tracing::error!(error = %err, "connectrpc proxy request failed");
            return HttpResponse::BadGateway()
                .content_type("text/plain; charset=utf-8")
                .body(format!("upstream connectrpc request failed: {err}"));
        }
    };

    let status = upstream.status();
    let headers: Vec<_> = upstream
        .headers()
        .iter()
        .filter(|(name, _)| !skip_header(name.as_str()))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();

    let stream = upstream
        .map(|chunk| chunk.map_err(|err| actix_web::error::ErrorBadGateway(err.to_string())));

    let mut response = HttpResponse::build(status);
    for (name, value) in headers {
        response.insert_header((name, value));
    }
    response.streaming(stream)
}

fn skip_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "host"
            | "content-length"
    )
}
