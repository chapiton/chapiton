//! The web page, compiled into the binary and served without copying it.

use std::borrow::Cow;

use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use rust_embed::{EmbeddedFile, RustEmbed};

/// `allow_missing` lets the server compile and be tested without the page.
#[derive(RustEmbed)]
#[folder = "../web/build"]
#[exclude = "*.gz"]
#[allow_missing = true]
struct Assets;

/// Served for the addresses that the page itself handles.
const APP: &str = "200.html";

pub async fn serve(uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path().trim_start_matches('/');
    let is_file =
        path.starts_with("_app/") || path.rsplit('/').next().is_some_and(|name| name.contains('.'));
    let name = if is_file { path } else { APP };

    let brotli = accepts_brotli(&headers).then(|| Assets::get(&format!("{name}.br"))).flatten();
    let encoded = brotli.is_some();
    let Some(file) = brotli.or_else(|| Assets::get(name)) else {
        let message = if is_file { "not found" } else { "this build has no web page" };
        return (StatusCode::NOT_FOUND, message).into_response();
    };
    respond(name, file, encoded, &headers)
}

fn respond(name: &str, file: EmbeddedFile, encoded: bool, headers: &HeaderMap) -> Response {
    let etag = etag(&file);
    // The build puts a hash of the content in the names below this folder.
    let cache = if name.starts_with("_app/immutable/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let mut response = Response::builder()
        .header(header::ETAG, &etag)
        .header(header::CACHE_CONTROL, cache)
        .header(header::VARY, "accept-encoding")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if headers.get(header::IF_NONE_MATCH).is_some_and(|known| known.as_bytes() == etag.as_bytes()) {
        response = response.status(StatusCode::NOT_MODIFIED);
        return response.body(Body::empty()).unwrap_or_default();
    }
    if encoded {
        response = response.header(header::CONTENT_ENCODING, "br");
    }
    let body = match file.data {
        Cow::Borrowed(bytes) => Bytes::from_static(bytes),
        Cow::Owned(bytes) => Bytes::from(bytes),
    };
    response
        .header(header::CONTENT_TYPE, content_type(name))
        .body(Body::from(body))
        .unwrap_or_default()
}

fn accepts_brotli(headers: &HeaderMap) -> bool {
    let accepted = headers.get(header::ACCEPT_ENCODING).and_then(|value| value.to_str().ok());
    accepted.is_some_and(|value| value.split(',').any(|encoding| encoding.trim() == "br"))
}

fn etag(file: &EmbeddedFile) -> String {
    use std::fmt::Write;
    let mut etag = String::from("\"");
    for byte in &file.metadata.sha256_hash()[..12] {
        let _ = write!(etag, "{byte:02x}");
    }
    etag.push('"');
    etag
}

/// The build only produces these types; guessing any other would need a table.
fn content_type(name: &str) -> &'static str {
    match name.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("woff2") => "font/woff2",
        Some("webmanifest") => "application/manifest+json",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
