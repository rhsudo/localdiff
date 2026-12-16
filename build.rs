use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=ui/dist");
    println!("cargo:rerun-if-changed=ui/src");
    println!("cargo:rerun-if-changed=ui/index.html");
    println!("cargo:rerun-if-changed=ui/style.css");

    let dist = Path::new("ui/dist");
    if !dist.join("index.html").is_file() || !dist.join("app.js").is_file() {
        panic!(
            "ui/dist is missing or incomplete.\n\
             Build the embedded UI first:\n\n    npm --prefix ui install && npm --prefix ui run build\n\n\
             then rerun cargo build / cargo test."
        );
    }

    println!("cargo:rerun-if-changed=proto");
    connectrpc_build::Config::new()
        .files(&[
            "proto/localdiff/v1/models.proto",
            "proto/localdiff/v1/jobs.proto",
        ])
        .includes(&["proto/"])
        .include_file("_connectrpc.rs")
        .compile()
        .expect("failed to generate ConnectRPC code");
}
