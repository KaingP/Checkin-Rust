//! assets.rs - Phục vụ tài nguyên giao diện nhúng sẵn (pre-compressed gzip, zero-copy)
//! Có hỗ trợ tự động đọc đè nếu người dùng đặt thư mục `public/` cạnh file thực thi.

use axum::body::Bytes;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use flate2::read::GzDecoder;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

include!(concat!(env!("OUT_DIR"), "/asset_etags.rs"));

static INDEX_HTML_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/index.html.gz"));
static HTML5_QRCODE_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/html5-qrcode.min.js.gz"));
static MANIFEST_JSON_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/manifest.json.gz"));

static INDEX_HTML_RAW: OnceLock<Bytes> = OnceLock::new();
static HTML5_QRCODE_RAW: OnceLock<Bytes> = OnceLock::new();
static MANIFEST_JSON_RAW: OnceLock<Bytes> = OnceLock::new();

struct EmbeddedAsset {
    disk_name: &'static str,
    content_type: &'static str,
    cache_control: &'static str,
    etag: &'static str,
    gzip_bytes: &'static [u8],
    raw_cache: &'static OnceLock<Bytes>,
}

const ASSET_INDEX: EmbeddedAsset = EmbeddedAsset {
    disk_name: "index.html",
    content_type: "text/html; charset=utf-8",
    cache_control: "no-cache",
    etag: ETAG_INDEX_HTML,
    gzip_bytes: INDEX_HTML_GZ,
    raw_cache: &INDEX_HTML_RAW,
};

const ASSET_QRCODE_JS: EmbeddedAsset = EmbeddedAsset {
    disk_name: "html5-qrcode.min.js",
    content_type: "application/javascript; charset=utf-8",
    cache_control: "public, max-age=31536000, immutable",
    etag: ETAG_HTML5_QRCODE,
    gzip_bytes: HTML5_QRCODE_GZ,
    raw_cache: &HTML5_QRCODE_RAW,
};

const ASSET_MANIFEST: EmbeddedAsset = EmbeddedAsset {
    disk_name: "manifest.json",
    content_type: "application/manifest+json; charset=utf-8",
    cache_control: "no-cache",
    etag: ETAG_MANIFEST_JSON,
    gzip_bytes: MANIFEST_JSON_GZ,
    raw_cache: &MANIFEST_JSON_RAW,
};

fn gunzip(gz: &[u8]) -> Bytes {
    let mut decoder = GzDecoder::new(gz);
    let mut out = Vec::with_capacity(gz.len().saturating_mul(3));
    let _ = decoder.read_to_end(&mut out);
    Bytes::from(out)
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_ascii_lowercase().contains("gzip"))
        .unwrap_or(false)
}

fn matches_etag(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|raw| {
            raw.split(',')
                .any(|part| part.trim() == etag || part.trim() == "*")
        })
        .unwrap_or(false)
}

fn serve_embedded(
    asset: &EmbeddedAsset,
    headers: &HeaderMap,
    disk_override: Option<&Path>,
) -> Response {
    // Nếu có thư mục public/ ngoài (hotfix tại sự kiện), ưu tiên đọc từ ổ đĩa
    if let Some(dir) = disk_override {
        let candidate = dir.join(asset.disk_name);
        if let Ok(bytes) = fs::read(&candidate) {
            return (
                StatusCode::OK,
                [
                    (
                        header::CONTENT_TYPE,
                        HeaderValue::from_static(asset.content_type),
                    ),
                    (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
                ],
                bytes,
            )
                .into_response();
        }
    }

    if matches_etag(headers, asset.etag) {
        return (
            StatusCode::NOT_MODIFIED,
            [
                (header::ETAG, HeaderValue::from_static(asset.etag)),
                (
                    header::CACHE_CONTROL,
                    HeaderValue::from_static(asset.cache_control),
                ),
                (header::VARY, HeaderValue::from_static("Accept-Encoding")),
            ],
        )
            .into_response();
    }

    if accepts_gzip(headers) {
        (
            StatusCode::OK,
            [
                (
                    header::CONTENT_TYPE,
                    HeaderValue::from_static(asset.content_type),
                ),
                (header::CONTENT_ENCODING, HeaderValue::from_static("gzip")),
                (
                    header::CACHE_CONTROL,
                    HeaderValue::from_static(asset.cache_control),
                ),
                (header::ETAG, HeaderValue::from_static(asset.etag)),
                (header::VARY, HeaderValue::from_static("Accept-Encoding")),
            ],
            Bytes::from_static(asset.gzip_bytes),
        )
            .into_response()
    } else {
        let raw = asset
            .raw_cache
            .get_or_init(|| gunzip(asset.gzip_bytes))
            .clone();
        (
            StatusCode::OK,
            [
                (
                    header::CONTENT_TYPE,
                    HeaderValue::from_static(asset.content_type),
                ),
                (
                    header::CACHE_CONTROL,
                    HeaderValue::from_static(asset.cache_control),
                ),
                (header::ETAG, HeaderValue::from_static(asset.etag)),
                (header::VARY, HeaderValue::from_static("Accept-Encoding")),
            ],
            raw,
        )
            .into_response()
    }
}

/// Phục vụ tài nguyên tĩnh (nhúng sẵn trong binary + hỗ trợ ghi đè nếu có thư mục public/ bên ngoài)
pub fn serve_static_path(
    path: &str,
    headers: &HeaderMap,
    disk_override: Option<&Path>,
) -> Response {
    let trimmed = path.trim_start_matches('/');
    match trimmed {
        "" | "index.html" => serve_embedded(&ASSET_INDEX, headers, disk_override),
        "html5-qrcode.min.js" => serve_embedded(&ASSET_QRCODE_JS, headers, disk_override),
        "manifest.json" => serve_embedded(&ASSET_MANIFEST, headers, disk_override),
        _ => (StatusCode::NOT_FOUND, "Not Found").into_response(),
    }
}
