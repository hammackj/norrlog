//! The pages the daemon serves itself: the browser view and the overlay.

use super::*;

pub(super) const OVERLAY_HTML: &str = include_str!("../../assets/overlay.html");

pub(super) const OVERLAY_CSS: &str = include_str!("../../assets/overlay.css");

pub(super) const OVERLAY_JS: &str = include_str!("../../assets/overlay.js");

pub(super) const INDEX_HTML: &str = include_str!("../../assets/index.html");

pub(super) fn html(body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response()
}

pub(super) async fn index() -> Response {
    html(INDEX_HTML)
}

pub(super) async fn overlay_page() -> Response {
    html(OVERLAY_HTML)
}

pub(super) async fn overlay_css() -> Response {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        OVERLAY_CSS,
    )
        .into_response()
}

pub(super) async fn overlay_js() -> Response {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        OVERLAY_JS,
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// REST
// ---------------------------------------------------------------------------
