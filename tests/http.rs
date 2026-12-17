use std::net::SocketAddr;

use actix_web::http::StatusCode;
use actix_web::{App, test, web};
use localdiff::{AppState, config::Config, embed::UiSource, routes};

fn dummy_connect_addr() -> SocketAddr {
    "127.0.0.1:1".parse().unwrap()
}

fn state(ui: UiSource) -> AppState {
    AppState::new(Config::default(), ui, dummy_connect_addr())
}

#[actix_web::test]
async fn embedded_shell_routes() {
    let data = web::Data::new(state(UiSource::embedded()));
    let app = test::init_service(App::new().app_data(data).configure(routes)).await;

    let body =
        test::call_and_read_body(&app, test::TestRequest::get().uri("/healthz").to_request()).await;
    assert_eq!(&body[..], b"ok");

    let index =
        test::call_and_read_body(&app, test::TestRequest::get().uri("/").to_request()).await;
    let index = String::from_utf8(index.to_vec()).unwrap();
    assert!(index.to_lowercase().contains("<html"));
    assert!(index.contains("app.js"));

    let app_js =
        test::call_and_read_body(&app, test::TestRequest::get().uri("/app.js").to_request()).await;
    assert!(String::from_utf8_lossy(&app_js).contains("localdiff"));

    let css = test::call_and_read_body(
        &app,
        test::TestRequest::get().uri("/style.css").to_request(),
    )
    .await;
    assert!(!css.is_empty());

    let logo = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/assets/localdiff.svg")
            .to_request(),
    )
    .await;
    assert_eq!(logo.status(), StatusCode::OK);
    assert_eq!(
        logo.headers()
            .get(actix_web::http::header::CONTENT_TYPE)
            .unwrap(),
        "image/svg+xml"
    );

    let missing =
        test::call_service(&app, test::TestRequest::get().uri("/nope").to_request()).await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

#[actix_web::test]
async fn responses_have_no_cors_headers() {
    let data = web::Data::new(state(UiSource::embedded()));
    let app = test::init_service(App::new().app_data(data).configure(routes)).await;

    for uri in ["/", "/healthz", "/app.js"] {
        let resp = test::call_service(&app, test::TestRequest::get().uri(uri).to_request()).await;
        assert!(resp.status().is_success(), "GET {uri}");
        assert!(
            resp.headers().get("access-control-allow-origin").is_none(),
            "unexpected CORS header on {uri}"
        );
    }
}

#[actix_web::test]
async fn disk_ui_dir_serves_files() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.html"), "<html>disk-index</html>").unwrap();
    std::fs::write(dir.path().join("style.css"), "body { color: red }").unwrap();
    std::fs::write(dir.path().join("app.js"), "console.log('disk')").unwrap();
    std::fs::create_dir_all(dir.path().join("assets")).unwrap();
    std::fs::write(dir.path().join("assets/sample.svg"), "<svg id=\"sample\"/>").unwrap();

    let data = web::Data::new(state(UiSource::disk(dir.path())));
    let app = test::init_service(App::new().app_data(data).configure(routes)).await;

    let index =
        test::call_and_read_body(&app, test::TestRequest::get().uri("/").to_request()).await;
    assert!(String::from_utf8_lossy(&index).contains("disk-index"));

    let svg = test::call_and_read_body(
        &app,
        test::TestRequest::get()
            .uri("/assets/sample.svg")
            .to_request(),
    )
    .await;
    assert!(String::from_utf8_lossy(&svg).contains("sample"));

    // traversal attempts are rejected by the UI source and by actix routing
    let traversal = test::TestRequest::get()
        .uri("/assets/%2e%2e/secret.txt")
        .to_request();
    let resp = test::call_service(&app, traversal).await;
    assert!(resp.status().is_client_error() || resp.status().is_server_error());
}
