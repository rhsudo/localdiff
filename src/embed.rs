use std::path::{Component, Path, PathBuf};

use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "ui/dist/"]
struct EmbeddedUi;

/// Where UI files come from: embedded at compile time, or a directory on disk.
#[derive(Debug, Clone)]
pub enum UiSource {
    Embedded,
    Disk(PathBuf),
}

impl UiSource {
    pub fn embedded() -> Self {
        Self::Embedded
    }

    pub fn disk(path: impl Into<PathBuf>) -> Self {
        Self::Disk(path.into())
    }

    pub fn get(&self, path: &str) -> Option<(Vec<u8>, String)> {
        let rel = normalize_asset_path(path)?;
        let mime = mime_guess::from_path(&rel)
            .first_or_octet_stream()
            .to_string();
        match self {
            Self::Embedded => EmbeddedUi::get(&rel).map(|f| (f.data.into_owned(), mime)),
            Self::Disk(root) => {
                let bytes = std::fs::read(root.join(&rel)).ok()?;
                Some((bytes, mime))
            }
        }
    }
}

fn normalize_asset_path(path: &str) -> Option<String> {
    if path.contains('\\') {
        return None;
    }
    let path = path.trim_start_matches('/');
    if path.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for comp in Path::new(path).components() {
        match comp {
            Component::Normal(part) => parts.push(part.to_str()?.to_string()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_traversal_and_absolute_paths() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "ok").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "secret").unwrap();
        let ui = UiSource::disk(dir.path());

        assert!(ui.get("../secret.txt").is_none());
        assert!(ui.get("assets/../../secret.txt").is_none());
        assert!(ui.get("assets/..\\secret.txt").is_none());
        assert!(ui.get("").is_none());
        assert!(ui.get("/").is_none());
        assert_eq!(ui.get("index.html").unwrap().0, b"ok");
        assert!(ui.get("/index.html").is_some());
    }

    #[test]
    fn guess_content_types() {
        let dir = tempfile::tempdir().unwrap();
        for (name, body) in [
            ("index.html", "<html></html>"),
            ("style.css", "body{}"),
            ("app.js", "console.log(1)"),
            ("assets/logo.svg", "<svg/>"),
        ] {
            let p = dir.path().join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, body).unwrap();
        }
        let ui = UiSource::disk(dir.path());
        assert_eq!(ui.get("index.html").unwrap().1, "text/html");
        assert_eq!(ui.get("style.css").unwrap().1, "text/css");
        assert!(ui.get("app.js").unwrap().1.contains("javascript"));
        assert_eq!(ui.get("assets/logo.svg").unwrap().1, "image/svg+xml");
    }
}
