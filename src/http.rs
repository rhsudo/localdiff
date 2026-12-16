use std::net::SocketAddr;
use std::sync::Arc;

use actix_web::{HttpResponse, web};

use crate::config::Config;
use crate::embed::UiSource;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub ui: UiSource,
    pub connect_addr: SocketAddr,
}

impl AppState {
    pub fn new(config: Config, ui: UiSource, connect_addr: SocketAddr) -> Self {
        Self::from_shared(Arc::new(config), ui, connect_addr)
    }

    pub fn from_shared(config: Arc<Config>, ui: UiSource, connect_addr: SocketAddr) -> Self {
        Self {
            config,
            ui,
            connect_addr,
        }
    }
}

/// Payload limit for proxied Connect requests: the configured upload limit plus envelope overhead.
pub fn payload_config(state: &AppState) -> web::PayloadConfig {
    let limit = state
        .config
        .server
        .max_upload_mb
        .saturating_mul(1024 * 1024)
        .saturating_add(1024 * 1024);
    web::PayloadConfig::new(limit)
}

pub fn routes(cfg: &mut web::ServiceConfig) {
    cfg.route("/healthz", web::get().to(healthz))
        .route("/", web::get().to(index))
        .route("/index.html", web::get().to(index))
        .route("/style.css", web::get().to(style))
        .route("/app.js", web::get().to(app))
        .route("/assets/{tail:.*}", web::get().to(asset));
    let proxy_client = awc::Client::new();
    cfg.route(
        "/diffusers.v1.{tail:.*}",
        web::route().to(move |req, body, state| {
            let client = proxy_client.clone();
            async move { crate::api::proxy::proxy(client, req, body, state).await }
        }),
    );
}

async fn healthz() -> HttpResponse {
    HttpResponse::Ok()
        .content_type("text/plain; charset=utf-8")
        .body("ok")
}

async fn index(state: web::Data<AppState>) -> HttpResponse {
    serve(&state, "index.html")
}

async fn style(state: web::Data<AppState>) -> HttpResponse {
    serve(&state, "style.css")
}

async fn app(state: web::Data<AppState>) -> HttpResponse {
    serve(&state, "app.js")
}

async fn asset(path: web::Path<String>, state: web::Data<AppState>) -> HttpResponse {
    serve(&state, &format!("assets/{}", path.into_inner()))
}

fn serve(state: &AppState, path: &str) -> HttpResponse {
    match state.ui.get(path) {
        Some((bytes, mime)) => HttpResponse::Ok().content_type(mime).body(bytes),
        None => HttpResponse::NotFound().body("not found"),
    }
}
