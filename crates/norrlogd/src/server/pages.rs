//! The pages the daemon serves itself: the browser view and the overlay.

use super::*;

/// The bundled item data, now empty.
///
/// It was a copy of 220 eqlwiki.com item pages (stats and icons), compiled in
/// as an offline fallback. The wiki states no license and the icons are game
/// art, so it could not ship in the open-source build. eqldb, which already
/// served 211 of the 220, is the only source now. `/api/wiki` and the `wiki`
/// field of `/api/item` stay, empty, so both apps keep working while they
/// still ask for them.
pub(super) const WIKI_ITEMS: &str = "{}";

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

pub(super) async fn wiki() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        WIKI_ITEMS,
    )
        .into_response()
}
