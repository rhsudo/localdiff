use std::sync::Arc;

use actix_web::{web, HttpResponse};

use crate::config::Config;
use crate::embed::UiSource;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub ui: UiSource,
}

impl AppState {
    pub fn new(config: Config, ui: UiSource) -> Self {
        Self {
            config: Arc::new(config),
            ui,
        }
    }
}

pub fn routes(cfg: &mut web::ServiceConfig) {
    cfg.route("/healthz", web::get().to(healthz))
        .route("/", web::get().to(index))
        .route("/index.html", web::get().to(index))
        .route("/style.css", web::get().to(style))
        .route("/app.js", web::get().to(app))
        .route("/assets/{tail:.*}", web::get().to(asset));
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
