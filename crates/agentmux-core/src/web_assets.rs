use axum::body::Body;
use axum::http::{header, Response, StatusCode};
use std::path::{Component, Path, PathBuf};

mod generated {
    include!(concat!(env!("OUT_DIR"), "/web_dist.rs"));
}

pub fn web_ui_enabled() -> bool {
    if let Ok(v) = std::env::var("MESHBOT_WEB") {
        return v == "1" || v.eq_ignore_ascii_case("true");
    }
    if let Ok(v) = std::env::var("AGENTMUX_WEB") {
        return v == "1" || v.eq_ignore_ascii_case("true");
    }
    false
}

fn disk_dist_dir() -> Option<PathBuf> {
    for var in ["MESHBOT_WEB_DIST", "AGENTMUX_WEB_DIST"] {
        if let Ok(p) = std::env::var(var) {
            let pb = PathBuf::from(p);
            if pb.join("index.html").is_file() {
                return Some(pb);
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let beside = dir.join("dist");
            if beside.join("index.html").is_file() {
                return Some(beside);
            }
        }
    }
    None
}

fn mime_for(path: &str) -> &'static str {
    let lower = path.to_lowercase();
    if lower.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if lower.ends_with(".js") || lower.ends_with(".mjs") {
        "application/javascript; charset=utf-8"
    } else if lower.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".json") {
        "application/json"
    } else if lower.ends_with(".woff2") {
        "font/woff2"
    } else if lower.ends_with(".ico") {
        "image/x-icon"
    } else {
        "application/octet-stream"
    }
}

fn clean_rel(raw: &str) -> Option<String> {
    let trimmed = raw.trim_start_matches('/');
    if trimmed.is_empty() {
        return Some("index.html".to_string());
    }
    let p = Path::new(trimmed);
    for c in p.components() {
        match c {
            Component::Normal(_) => {}
            _ => return None,
        }
    }
    Some(trimmed.to_string())
}

fn read_asset(rel: &str) -> Option<Vec<u8>> {
    if let Some(dir) = disk_dist_dir() {
        let p = dir.join(rel);
        if p.is_file() {
            if let Ok(bytes) = std::fs::read(&p) {
                return Some(bytes);
            }
        }
    }
    generated::embedded_asset(rel).map(|s| s.to_vec())
}

pub fn has_web_bundle() -> bool {
    read_asset("index.html").is_some()
}

pub fn serve(raw_path: &str) -> Response<Body> {
    let Some(rel) = clean_rel(raw_path) else {
        return Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .body(Body::from("invalid path"))
            .unwrap();
    };

    if let Some(bytes) = read_asset(&rel) {
        let cache = if rel.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime_for(&rel))
            .header(header::CACHE_CONTROL, cache)
            .body(Body::from(bytes))
            .unwrap();
    }

    // SPA fallback for client routes (never for /assets/* or /api/*)
    if !rel.starts_with("assets/") && !rel.starts_with("api/") {
        if let Some(bytes) = read_asset("index.html") {
            return Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .header(header::CACHE_CONTROL, "no-cache")
                .body(Body::from(bytes))
                .unwrap();
        }
    }

    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from("Web UI bundle not found. Run `bun run build` or set MESHBOT_WEB_DIST."))
        .unwrap()
}
