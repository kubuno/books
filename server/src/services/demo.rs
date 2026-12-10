//! Demo mode (`KUBUNO_DEMO_MODE=1`, set by the core on a public demo instance).
//!
//! In the demo the module never calls a third party on behalf of a tester: the
//! online metadata search (Open Library, Google Books, Wikipedia), the cover
//! downloads from a URL and the automatic series enrichment are off, on the
//! routes ([`demo_guard`]) and in the services themselves ([`enabled`]).
//! Reading, the embedded-metadata import and the local organisation features
//! keep working.

use std::sync::atomic::{AtomicBool, Ordering};

use axum::{
    body::Body,
    extract::{Request, State},
    http::{Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

use crate::state::AppState;

/// Message shown by every refusal.
pub const DEMO_DISABLED_MESSAGE: &str = "Disabled in the demo";

static DEMO: AtomicBool = AtomicBool::new(false);

/// Records the demo switch once at startup, for the service functions that have
/// no access to the settings.
pub fn init(on: bool) {
    DEMO.store(on, Ordering::Relaxed);
}

/// `true` when the module runs in demo mode (see [`init`]).
pub fn enabled() -> bool {
    DEMO.load(Ordering::Relaxed)
}

/// `true` when the demo forbids `method path`. `path` is as the module routes
/// it; a leading `/api/v1/books` or `/books` followed by a known root is tolerated.
pub fn is_blocked(method: &Method, path: &str) -> bool {
    let p = path.strip_prefix("/api/v1/books").unwrap_or(path);
    let segs: Vec<&str> = p.trim_matches('/').split('/').collect();
    let post = *method == Method::POST;

    // Online search.
    if segs.first() == Some(&"metadata") {
        return true;
    }
    // Online presentation of a series, and its automatic refresh.
    if segs.len() == 3 && segs[0] == "series" && matches!(segs[2], "apply-metadata" | "refresh-metadata") {
        return true;
    }
    // Applying an online candidate (also downloads a cover from a URL).
    if segs.len() == 3 && segs[0] == "books" && segs[2] == "apply-metadata" {
        return true;
    }
    // Whole-library web enrichment of the series.
    post && segs.len() == 3 && segs[0] == "libraries" && segs[2] == "refresh-series-metadata"
}

/// Layer refusing the requests of [`is_blocked`] with a 403.
pub async fn demo_guard(State(state): State<AppState>, req: Request<Body>, next: Next) -> Response {
    if state.settings.demo_mode && is_blocked(req.method(), req.uri().path()) {
        tracing::info!(method = %req.method(), path = %req.uri().path(), "Demo mode: request refused");
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "DEMO_DISABLED",
                "message": DEMO_DISABLED_MESSAGE,
                "demo": true,
            })),
        )
            .into_response();
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn online_routes_are_refused() {
        let id = "0b9d3f5e-0000-4000-8000-000000000001";
        for (m, p) in [
            (Method::GET, "/metadata/search".to_string()),
            (Method::GET, "/metadata/series-search".to_string()),
            (Method::POST, format!("/books/{id}/apply-metadata")),
            (Method::POST, format!("/series/{id}/apply-metadata")),
            (Method::POST, format!("/series/{id}/refresh-metadata")),
            (Method::POST, format!("/libraries/{id}/refresh-series-metadata")),
            (Method::GET, "/api/v1/books/metadata/search".to_string()),
        ] {
            assert!(is_blocked(&m, &p), "{m} {p} must be refused");
        }
    }

    #[test]
    fn local_features_stay_available() {
        let id = "0b9d3f5e-0000-4000-8000-000000000001";
        for (m, p) in [
            (Method::GET, "/books".to_string()),
            (Method::GET, format!("/books/{id}")),
            (Method::PATCH, format!("/books/{id}")),
            (Method::POST, format!("/books/{id}/refresh-metadata")),
            (Method::POST, format!("/libraries/{id}/refresh-metadata")),
            (Method::GET, format!("/books/{id}/cover")),
            (Method::GET, "/opds".to_string()),
            (Method::POST, "/collections".to_string()),
        ] {
            assert!(!is_blocked(&m, &p), "{m} {p} must stay available");
        }
    }
}
