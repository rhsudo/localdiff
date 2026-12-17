use std::net::SocketAddr;
use std::sync::Arc;

use actix_web::{HttpRequest, HttpResponse, web};
use ractor::call_t;

use crate::actors::{ActorHandles, job_supervisor::JobSupervisorMsg};
use crate::api::auth;
use crate::config::Config;
use crate::embed::UiSource;

#[derive(Debug, Clone, serde::Deserialize, Default)]
struct MediaQuery {
    #[serde(default)]
    token: Option<String>,
}

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub ui: UiSource,
    pub connect_addr: SocketAddr,
    pub actors: Option<ActorHandles>,
}

impl AppState {
    pub fn with_actors(mut self, actors: ActorHandles) -> Self {
        self.actors = Some(actors);
        self
    }

    pub fn new(config: Config, ui: UiSource, connect_addr: SocketAddr) -> Self {
        Self::from_shared(Arc::new(config), ui, connect_addr)
    }

    pub fn from_shared(config: Arc<Config>, ui: UiSource, connect_addr: SocketAddr) -> Self {
        Self {
            config,
            ui,
            connect_addr,
            actors: None,
        }
    }
}

pub fn routes(cfg: &mut web::ServiceConfig) {
    cfg.route("/healthz", web::get().to(healthz))
        .route("/mcp", web::route().to(crate::api::mcp::handle))
        .route("/", web::get().to(index))
        .route("/index.html", web::get().to(index))
        .route("/style.css", web::get().to(style))
        .route("/app.js", web::get().to(app))
        .route("/assets/{tail:.*}", web::get().to(asset))
        .route("/media/{job_id}/{file}", web::get().to(media));

    let proxy_client = awc::Client::new();
    cfg.route(
        "/localdiff.v1.{tail:.*}",
        web::route().to(
            move |req: HttpRequest, body: web::Payload, state: web::Data<AppState>| {
                let client = proxy_client.clone();
                async move { crate::api::proxy::proxy(client, req, body, state).await }
            },
        ),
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

fn valid_job_id(job_id: &str) -> bool {
    !job_id.is_empty()
        && job_id.len() <= 64
        && job_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

async fn media(
    path: web::Path<(String, String)>,
    query: web::Query<MediaQuery>,
    req: HttpRequest,
    state: web::Data<AppState>,
) -> HttpResponse {
    let (job_id, file) = path.into_inner();
    if !auth::media_authorized(&state.config, &req, &job_id, &file, query.token.as_deref()) {
        return auth::unauthorized_response();
    }
    if !valid_job_id(&job_id) || !crate::runner::validate_basename(&file) {
        return HttpResponse::NotFound().body("not found");
    }
    let Some(actors) = state.actors.as_ref() else {
        return HttpResponse::NotFound().body("not found");
    };
    let allowed = call_t!(
        actors.job_supervisor,
        JobSupervisorMsg::ResolveArtifact,
        3_000,
        job_id.clone(),
        file.clone()
    )
    .unwrap_or(false);
    if !allowed {
        return HttpResponse::NotFound().body("not found");
    }
    let path = state
        .config
        .server
        .data_dir
        .join("jobs")
        .join(&job_id)
        .join(&file);
    match std::fs::read(&path) {
        Ok(bytes) => {
            let mime = mime_guess::from_path(&file)
                .first_or_octet_stream()
                .to_string();
            HttpResponse::Ok().content_type(mime).body(bytes)
        }
        Err(_) => HttpResponse::NotFound().body("not found"),
    }
}
