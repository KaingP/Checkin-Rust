//! server.rs - Server soát vé offline (HTTPS + SQLite WAL + Axum)
//! Sự kiện: Hùng Vương Concert: GAME ON

use crate::assets;
use crate::db::{
    backup_timestamp_now, cleanup_old_backups, default_data_dir, resolve_base_dir, resolve_db_path,
    vietnam_iso_now, Db,
};
use crate::export::export_data;
use crate::import::{import_tickets_data, to_bool, to_str, to_str_opt};
use crate::qr;
use crate::tls;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as HyperAutoBuilder;
use hyper_util::service::TowerToHyperService;
use rusqlite::{params, params_from_iter, types::Value as SqlValue, OptionalExtension};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::net::{IpAddr, SocketAddr, TcpListener as StdTcpListener};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_rustls::TlsAcceptor;

pub const APP_ID: &str = "soatve-hvc-gameon";
const MAX_BODY_SIZE: usize = 20 * 1024 * 1024; // 20 MB
static BACKUP_DOWNLOAD_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
pub struct AppState {
    pub db: Db,
    pub backup_dir: PathBuf,
    pub active_port: Arc<AtomicU16>,
    pub public_dir: Option<PathBuf>,
}

async fn static_asset_handler(
    State(state): State<AppState>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    assets::serve_static_path(uri.path(), &headers, state.public_dir.as_deref())
}

/// Tạo Axum Router đầy đủ (nhúng sẵn giao diện web trong binary)
pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(api_health))
        .route("/api/scan", post(api_scan))
        .route("/api/manual-checkin", post(api_manual_checkin))
        .route("/api/stats", get(api_stats))
        .route(
            "/api/tickets",
            get(api_list_tickets).delete(api_clear_all_tickets),
        )
        .route("/api/tickets/clear", post(api_clear_all_tickets))
        .route(
            "/api/tickets/{code}",
            get(api_ticket_detail).delete(api_delete_single_ticket),
        )
        .route("/api/tickets/{code}/note", post(api_update_ticket_note))
        .route("/api/tickets/{code}/delete", post(api_delete_single_ticket))
        .route("/api/import", post(api_import))
        .route("/api/search", get(api_search))
        .route("/api/undo", post(api_undo))
        .route("/api/export", get(api_export))
        .route("/api/backup/download", get(api_backup_download))
        .route("/api/admin/tickets", get(api_admin_tickets))
        .route("/api/system-info", get(api_system_info))
        .route("/qr", get(page_qr))
        .route("/admin", get(redirect_home))
        .route("/admin.html", get(redirect_home))
        .fallback(static_asset_handler)
        .layer(DefaultBodyLimit::max(MAX_BODY_SIZE))
        .with_state(state)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_form(input: &[u8]) -> String {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        match input[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < input.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(input[i + 1]), hex_val(input[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_form_urlencoded(body: &[u8]) -> Map<String, Value> {
    let mut map = Map::new();
    for pair in body.split(|&b| b == b'&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.iter().position(|&b| b == b'=') {
            Some(pos) => (&pair[..pos], &pair[pos + 1..]),
            None => (pair, &[][..]),
        };
        map.insert(
            percent_decode_form(k),
            Value::String(percent_decode_form(v)),
        );
    }
    map
}

fn parse_body_value(headers: &HeaderMap, body: &Bytes) -> Result<Value, (StatusCode, Json<Value>)> {
    if body.is_empty() || body.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(Value::Object(Map::new()));
    }
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();

    if ct.contains("application/x-www-form-urlencoded") {
        return Ok(Value::Object(parse_form_urlencoded(body)));
    }

    match serde_json::from_slice::<Value>(body) {
        Ok(v) if v.is_object() => Ok(v),
        Ok(_) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "success": false,
                "status": "INVALID",
                "message": "Dữ liệu JSON không hợp lệ (cần một JSON object)"
            })),
        )),
        Err(_) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "success": false,
                "status": "INVALID",
                "message": "Định dạng JSON trong request không hợp lệ"
            })),
        )),
    }
}

fn format_vi_number(val: f64) -> String {
    let rounded = val.round() as i64;
    let neg = rounded < 0;
    let s = rounded.unsigned_abs().to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3 + 1);
    if neg {
        out.push('-');
    }
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(b as char);
    }
    out
}

#[derive(Debug, Clone)]
struct TicketRow {
    code: String,
    name: Option<String>,
    phone: Option<String>,
    email: Option<String>,
    order_id: Option<String>,
    label: Option<String>,
    ticket_type: Option<String>,
    status: Option<String>,
    checked_in: i64,
    checked_at: Option<String>,
    gate: Option<String>,
    issued_at: Option<String>,
    note: Option<String>,
    raw_json: Option<String>,
}

fn get_ticket_by_code(
    conn: &rusqlite::Connection,
    code: &str,
) -> rusqlite::Result<Option<TicketRow>> {
    let mut stmt = conn.prepare_cached(
        "SELECT code, name, phone, email, order_id, label, type, status, checked_in, checked_at, gate, issued_at, note, raw_json
         FROM tickets WHERE code = ?1",
    )?;
    stmt.query_row(params![code], |row| {
        Ok(TicketRow {
            code: row.get(0)?,
            name: row.get(1)?,
            phone: row.get(2)?,
            email: row.get(3)?,
            order_id: row.get(4)?,
            label: row.get(5)?,
            ticket_type: row.get(6)?,
            status: row.get(7)?,
            checked_in: row.get(8)?,
            checked_at: row.get(9)?,
            gate: row.get(10)?,
            issued_at: row.get(11)?,
            note: row.get(12)?,
            raw_json: row.get(13)?,
        })
    })
    .optional()
}

/// Logic xử lý check-in chung cho quét QR và nhập tay (ATOMIC transaction)
pub fn handle_checkin(db: &Db, raw_code: &Value, raw_gate: &Value) -> (StatusCode, Value) {
    let code = to_str(raw_code).to_uppercase();
    let gate_raw = to_str(raw_gate);
    let gate = if gate_raw.is_empty() {
        "Cổng chính".to_string()
    } else {
        gate_raw
    };
    let now = vietnam_iso_now();

    if code.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            json!({
                "status": "INVALID",
                "valid": false,
                "message": "Mã vé không được để trống"
            }),
        );
    }

    let mut conn = db.lock();

    // ATOMIC UPDATE + INSERT scan_log trong cùng 1 transaction
    let updated_changes = {
        let Ok(tx) = conn.transaction() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "status": "ERROR", "valid": false, "message": "Lỗi cơ sở dữ liệu khi soát vé" }),
            );
        };
        let changes = match tx
            .prepare_cached(
                "UPDATE tickets SET checked_in = 1, checked_at = ?1, gate = ?2 WHERE code = ?3 AND checked_in = 0 AND status = 'VALID'",
            )
            .and_then(|mut stmt| stmt.execute(params![now, gate, code]))
        {
            Ok(c) => c,
            Err(e) => {
                eprintln!("[SCAN DB ERROR] Lỗi cập nhật vé {}: {}", code, e);
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "status": "ERROR", "valid": false, "message": "Lỗi cơ sở dữ liệu khi soát vé" }),
                );
            }
        };
        if changes == 1 {
            if let Err(e) = tx
                .prepare_cached(
                    "INSERT INTO scan_log (code, result, gate, at) VALUES (?1, 'OK', ?2, ?3)",
                )
                .and_then(|mut stmt| stmt.execute(params![code, gate, now]))
            {
                eprintln!("[SCAN DB ERROR] Lỗi ghi scan_log vé {}: {}", code, e);
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "status": "ERROR", "valid": false, "message": "Lỗi ghi nhật ký soát vé" }),
                );
            }
        }
        if let Err(e) = tx.commit() {
            eprintln!("[SCAN DB ERROR] Lỗi commit vé {}: {}", code, e);
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "status": "ERROR", "valid": false, "message": "Lỗi commit giao dịch soát vé" }),
            );
        }
        changes
    };

    if updated_changes == 1 {
        let Ok(Some(ticket)) = get_ticket_by_code(&conn, &code) else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "status": "ERROR", "valid": false, "message": "Lỗi đọc thông tin vé sau khi check-in" }),
            );
        };
        let order_remaining: i64 = match ticket.order_id.as_deref() {
            Some(oid) if !oid.is_empty() => conn
                .prepare_cached(
                    "SELECT COUNT(*) FROM tickets WHERE order_id = ?1 AND status = 'VALID' AND checked_in = 0",
                )
                .and_then(|mut stmt| stmt.query_row(params![oid], |r| r.get(0)))
                .unwrap_or(0),
            _ => 0,
        };
        println!(
            "[SCAN OK] Cổng: {} | Mã: {} | Vé: {} | Tên: {}",
            gate,
            code,
            ticket.label.as_deref().unwrap_or(""),
            ticket.name.as_deref().unwrap_or("")
        );
        return (
            StatusCode::OK,
            json!({
                "status": "OK",
                "valid": true,
                "code": ticket.code,
                "name": ticket.name,
                "label": ticket.label,
                "type": ticket.ticket_type,
                "orderId": ticket.order_id,
                "orderRemaining": order_remaining,
                "note": ticket.note.unwrap_or_default(),
                "at": now,
                "gate": gate,
                "message": "Thành công!"
            }),
        );
    }

    // Update không thành công -> phân tích nguyên nhân
    let ticket_opt = match get_ticket_by_code(&conn, &code) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[SCAN DB ERROR] Lỗi truy vấn vé {}: {}", code, e);
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "status": "ERROR", "valid": false, "message": "Lỗi cơ sở dữ liệu khi kiểm tra vé" }),
            );
        }
    };

    let Some(ticket) = ticket_opt else {
        let _ = conn.execute(
            "INSERT INTO scan_log (code, result, gate, at) VALUES (?1, 'INVALID', ?2, ?3)",
            params![code, gate, now],
        );
        println!("[SCAN INVALID] Cổng: {} | Mã không tồn tại: {}", gate, code);
        return (
            StatusCode::OK,
            json!({
                "status": "INVALID",
                "valid": false,
                "code": code,
                "message": "Mã vé không tồn tại trong hệ thống"
            }),
        );
    };

    let status_str = ticket.status.as_deref().unwrap_or("");
    if status_str != "VALID" {
        let _ = conn.execute(
            "INSERT INTO scan_log (code, result, gate, at) VALUES (?1, 'NOT_VALID_STATUS', ?2, ?3)",
            params![code, gate, now],
        );
        println!(
            "[SCAN NOT_VALID] Cổng: {} | Mã: {} | Trạng thái vé: {}",
            gate, code, status_str
        );
        return (
            StatusCode::OK,
            json!({
                "status": "NOT_VALID_STATUS",
                "valid": false,
                "code": code,
                "name": ticket.name,
                "ticketStatus": ticket.status,
                "message": format!("Vé không hợp lệ (Trạng thái: {})", status_str)
            }),
        );
    }

    if ticket.checked_in == 1 {
        let _ = conn.execute(
            "INSERT INTO scan_log (code, result, gate, at) VALUES (?1, 'DUPLICATE', ?2, ?3)",
            params![code, gate, now],
        );
        let checked_at_str = ticket.checked_at.as_deref().unwrap_or("");
        let gate_suffix = match ticket.gate.as_deref() {
            Some(g) if !g.is_empty() => format!("({})", g),
            _ => String::new(),
        };
        println!(
            "[SCAN DUPLICATE] Cổng: {} | Mã: {} | Đã vào lúc: {} tại {}",
            gate,
            code,
            checked_at_str,
            ticket.gate.as_deref().unwrap_or("")
        );
        return (
            StatusCode::OK,
            json!({
                "status": "DUPLICATE",
                "valid": false,
                "code": code,
                "name": ticket.name,
                "label": ticket.label,
                "note": ticket.note.unwrap_or_default(),
                "at": ticket.checked_at,
                "gate": ticket.gate,
                "message": format!("Vé đã được soát lúc {} {}", checked_at_str, gate_suffix)
            }),
        );
    }

    let _ = conn.execute(
        "INSERT INTO scan_log (code, result, gate, at) VALUES (?1, 'ERROR', ?2, ?3)",
        params![code, gate, now],
    );
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({ "status": "ERROR", "valid": false, "message": "Lỗi không xác định khi soát vé" }),
    )
}

fn run_undo_tx(db: &Db, code: &str, gate: &str, now: &str) -> Result<usize, String> {
    let mut conn = db.lock();
    let tx = conn
        .transaction()
        .map_err(|e| format!("Lỗi tạo transaction undo: {}", e))?;
    let changes = tx
        .prepare_cached(
            "UPDATE tickets SET checked_in = 0, checked_at = NULL, gate = NULL WHERE code = ?1 AND checked_in = 1",
        )
        .and_then(|mut stmt| stmt.execute(params![code]))
        .map_err(|e| format!("Lỗi cập nhật undo: {}", e))?;
    if changes == 1 {
        tx.prepare_cached(
            "INSERT INTO scan_log (code, result, gate, at) VALUES (?1, 'UNDO', ?2, ?3)",
        )
        .and_then(|mut stmt| stmt.execute(params![code, gate, now]))
        .map_err(|e| format!("Lỗi ghi scan_log undo: {}", e))?;
    }
    tx.commit().map_err(|e| format!("Lỗi commit undo: {}", e))?;
    Ok(changes)
}

// ---------------------------------------------------------------------------
// API HANDLERS
// ---------------------------------------------------------------------------

async fn api_health() -> Json<Value> {
    Json(json!({ "app": APP_ID, "ok": true }))
}

async fn redirect_home() -> (StatusCode, [(header::HeaderName, &'static str); 1]) {
    (StatusCode::FOUND, [(header::LOCATION, "/")])
}

async fn api_scan(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let payload = match parse_body_value(&headers, &body) {
        Ok(v) => v,
        Err(err) => return err,
    };
    let code = payload.get("code").cloned().unwrap_or(Value::Null);
    let gate = payload.get("gate").cloned().unwrap_or(Value::Null);
    let (status, resp) = handle_checkin(&state.db, &code, &gate);
    (status, Json(resp))
}

async fn api_manual_checkin(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let payload = match parse_body_value(&headers, &body) {
        Ok(v) => v,
        Err(err) => return err,
    };
    let clean_code = to_str_opt(payload.get("code")).to_uppercase();
    if clean_code.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "status": "INVALID", "message": "Mã vé không được để trống" })),
        );
    }

    let ticket = {
        let conn = state.db.lock();
        get_ticket_by_code(&conn, &clean_code).ok().flatten()
    };
    let Some(ticket) = ticket else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "status": "INVALID", "message": "Mã vé không tồn tại trong hệ thống" })),
        );
    };

    let now = vietnam_iso_now();
    let gate_raw = to_str_opt(payload.get("gate"));
    let gate_name = if gate_raw.is_empty() {
        "Thủ công".to_string()
    } else {
        gate_raw
    };
    let toggle = payload.get("toggle").map(to_bool).unwrap_or(false);

    if ticket.checked_in == 1 && toggle {
        match run_undo_tx(&state.db, &clean_code, &gate_name, &now) {
            Ok(1) => {
                println!("[MANUAL UNDO] Mã: {} -> Chưa soát", clean_code);
                return (
                    StatusCode::OK,
                    Json(json!({
                        "status": "OK",
                        "checked_in": 0,
                        "checked_at": null,
                        "message": "Đã hoàn tác trạng thái Chưa soát"
                    })),
                );
            }
            _ => {
                return (
                    StatusCode::CONFLICT,
                    Json(
                        json!({ "status": "ERROR", "message": "Vé đã được hoàn tác ở thiết bị khác" }),
                    ),
                );
            }
        }
    }

    let (_, mut resp) = handle_checkin(
        &state.db,
        &Value::String(clean_code.clone()),
        &Value::String(gate_name),
    );
    if resp.get("status").and_then(|v| v.as_str()) == Some("OK") {
        println!("[MANUAL CHECKIN] Mã: {} -> Đã soát", clean_code);
        if let Some(obj) = resp.as_object_mut() {
            let at = obj.get("at").cloned().unwrap_or(Value::Null);
            obj.insert("checked_in".to_string(), json!(1));
            obj.insert("checked_at".to_string(), at);
            obj.insert(
                "message".to_string(),
                Value::String("Đã chuyển sang Đã soát".to_string()),
            );
        }
        return (StatusCode::OK, Json(resp));
    }

    (StatusCode::CONFLICT, Json(resp))
}

async fn api_stats(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    let conn = state.db.lock();

    let stats_res = conn
        .prepare_cached(
            r#"
        SELECT
          COUNT(*) AS total_all,
          COALESCE(SUM(CASE WHEN checked_in = 1 THEN 1 ELSE 0 END), 0) AS checked,
          COALESCE(SUM(CASE WHEN status != 'VALID' AND checked_in = 0 THEN 1 ELSE 0 END), 0) AS cancelled,
          COALESCE(SUM(CASE WHEN status = 'VALID' THEN 1 ELSE 0 END), 0) AS total_valid,
          COALESCE(SUM(CASE WHEN status = 'VALID' AND checked_in = 0 THEN 1 ELSE 0 END), 0) AS remaining
        FROM tickets
        "#,
        )
        .and_then(|mut stmt| {
            stmt.query_row([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })
        });

    let (total_all, checked, cancelled, total_valid, remaining) = match stats_res {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            );
        }
    };

    let mut by_gate = Map::new();
    if let Ok(mut stmt) = conn.prepare_cached(
        "SELECT gate, COUNT(*) AS count
         FROM tickets
         WHERE checked_in = 1 AND gate IS NOT NULL
         GROUP BY gate
         ORDER BY count DESC",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        {
            for (g, c) in rows.flatten() {
                by_gate.insert(g, json!(c));
            }
        }
    }

    let mut recent_scans = Vec::new();
    if let Ok(mut stmt) = conn.prepare_cached(
        "SELECT l.id, l.code, l.result, l.gate, l.at, t.name, t.label, t.type
         FROM scan_log l
         LEFT JOIN tickets t ON l.code = t.code
         ORDER BY l.id DESC
         LIMIT 20",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "code": r.get::<_, Option<String>>(1)?,
                "result": r.get::<_, Option<String>>(2)?,
                "gate": r.get::<_, Option<String>>(3)?,
                "at": r.get::<_, Option<String>>(4)?,
                "name": r.get::<_, Option<String>>(5)?,
                "label": r.get::<_, Option<String>>(6)?,
                "type": r.get::<_, Option<String>>(7)?
            }))
        }) {
            for item in rows.flatten() {
                recent_scans.push(item);
            }
        }
    }

    (
        StatusCode::OK,
        Json(json!({
            "all": total_all,
            "checked": checked,
            "unchecked": remaining,
            "cancelled": cancelled,
            "total": total_valid,
            "totalAll": total_all,
            "remaining": remaining,
            "by_gate": by_gate,
            "recent_scans": recent_scans
        })),
    )
}

fn build_filter_clause(filter: &str, search: &str) -> (String, Vec<SqlValue>) {
    let mut clauses: Vec<&str> = Vec::new();
    let mut params_vec: Vec<SqlValue> = Vec::new();

    match filter {
        "checked" => clauses.push("checked_in = 1"),
        "unchecked" => clauses.push("checked_in = 0 AND status = 'VALID'"),
        "invalid" => clauses.push("status != 'VALID'"),
        _ => {}
    }

    if !search.is_empty() {
        clauses.push("(code LIKE ? OR name LIKE ? OR phone LIKE ? OR order_id LIKE ?)");
        let pat = format!("%{}%", search);
        for _ in 0..4 {
            params_vec.push(SqlValue::Text(pat.clone()));
        }
    }

    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", clauses.join(" AND "))
    };
    (where_sql, params_vec)
}

async fn api_list_tickets(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let status = q
        .get("status")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("all");
    let search = q.get("search").map(|s| s.trim()).unwrap_or("");
    let page: i64 = q
        .get("page")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|&p| p >= 1)
        .unwrap_or(1);
    let limit: i64 = q
        .get("limit")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|&l| l >= 1)
        .unwrap_or(20)
        .clamp(1, 100);
    let offset = (page - 1).saturating_mul(limit);

    let (where_sql, base_params) = build_filter_clause(status, search);
    let conn = state.db.lock();

    let count_sql = format!("SELECT COUNT(*) AS total FROM tickets {}", where_sql);
    let total: i64 = match conn.query_row(&count_sql, params_from_iter(base_params.iter()), |r| {
        r.get(0)
    }) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            );
        }
    };

    let data_sql = format!(
        "SELECT code, name, phone, email, order_id, label, type, status, checked_in, checked_at, gate, issued_at, note
         FROM tickets
         {}
         ORDER BY checked_at DESC, order_id ASC, code ASC
         LIMIT ? OFFSET ?",
        where_sql
    );
    let mut data_params = base_params;
    data_params.push(SqlValue::Integer(limit));
    data_params.push(SqlValue::Integer(offset));

    let mut stmt = match conn.prepare(&data_sql) {
        Ok(s) => s,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            );
        }
    };

    let rows_iter = match stmt.query_map(params_from_iter(data_params.iter()), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, i64>(8)?,
            r.get::<_, Option<String>>(9)?,
            r.get::<_, Option<String>>(10)?,
            r.get::<_, Option<String>>(11)?,
            r.get::<_, Option<String>>(12)?,
        ))
    }) {
        Ok(it) => it,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            );
        }
    };

    let mut tickets = Vec::new();
    for (idx, row_res) in rows_iter.enumerate() {
        if let Ok((
            code,
            name,
            phone,
            email,
            order_id,
            label,
            ttype,
            tstatus,
            checked_in,
            checked_at,
            gate,
            issued_at,
            note,
        )) = row_res
        {
            tickets.push(json!({
                "stt": offset.saturating_add(idx as i64).saturating_add(1),
                "code": code,
                "name": name.unwrap_or_default(),
                "email": email.unwrap_or_default(),
                "phone": phone.unwrap_or_default(),
                "orderId": order_id.unwrap_or_default(),
                "label": label.filter(|s| !s.is_empty()).unwrap_or_else(|| "Vé 1/1".to_string()),
                "type": ttype.filter(|s| !s.is_empty()).unwrap_or_else(|| "Vé Sự Kiện".to_string()),
                "status": tstatus,
                "checkedIn": checked_in,
                "displayStatus": if checked_in == 1 { "Đã soát" } else { "Chưa soát" },
                "checkedAt": checked_at,
                "issuedAt": issued_at,
                "gate": gate,
                "note": note.unwrap_or_default()
            }));
        }
    }

    let total_pages = (total.saturating_add(limit - 1) / limit).max(1);
    (
        StatusCode::OK,
        Json(json!({
            "total": total,
            "page": page,
            "limit": limit,
            "totalPages": total_pages,
            "tickets": tickets
        })),
    )
}

async fn api_ticket_detail(
    State(state): State<AppState>,
    AxumPath(raw_code): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    let code = raw_code.trim().to_uppercase();
    let conn = state.db.lock();
    let ticket_opt = get_ticket_by_code(&conn, &code).ok().flatten();

    let Some(ticket) = ticket_opt else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Không tìm thấy vé" })),
        );
    };

    let mut payment_info = String::new();
    if let Some(ref rj) = ticket.raw_json {
        if !rj.trim().is_empty() {
            match serde_json::from_str::<Value>(rj) {
                Ok(Value::Object(parsed)) => {
                    let mut parts = Vec::new();
                    let issued_by = to_str_opt(parsed.get("issuedBy"));
                    if !issued_by.is_empty() {
                        parts.push(format!("Nguồn: {}", issued_by));
                    }
                    let payos_code = to_str_opt(parsed.get("payosOrderCode"));
                    if !payos_code.is_empty() {
                        parts.push(format!("Mã GD: {}", payos_code));
                    }
                    if let Some(up) = parsed.get("unitPrice") {
                        let price_num = match up {
                            Value::Number(n) => n.as_f64(),
                            Value::String(s) => s.trim().parse::<f64>().ok(),
                            _ => None,
                        };
                        if let Some(n) = price_num {
                            if n != 0.0 && n.is_finite() {
                                parts.push(format!("Giá: {} đ", format_vi_number(n)));
                            }
                        }
                    }
                    payment_info = parts.join(" | ");
                }
                Err(e) => {
                    eprintln!("[TICKET DETAIL] raw_json của vé {} bị lỗi: {}", code, e);
                }
                _ => {}
            }
        }
    }

    (
        StatusCode::OK,
        Json(json!({
            "code": ticket.code,
            "name": ticket.name,
            "email": ticket.email,
            "phone": ticket.phone,
            "orderId": ticket.order_id,
            "label": ticket.label,
            "type": ticket.ticket_type,
            "status": ticket.status,
            "checkedIn": ticket.checked_in,
            "displayStatus": if ticket.checked_in == 1 { "Đã soát" } else { "Chưa soát" },
            "checkedAt": ticket.checked_at,
            "gate": ticket.gate,
            "issuedAt": ticket.issued_at,
            "note": ticket.note.unwrap_or_default(),
            "paymentInfo": payment_info
        })),
    )
}

async fn api_update_ticket_note(
    State(state): State<AppState>,
    AxumPath(raw_code): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let code = raw_code.trim().to_uppercase();
    let payload = match parse_body_value(&headers, &body) {
        Ok(v) => v,
        Err(err) => return err,
    };
    let note = to_str_opt(payload.get("note"));

    let conn = state.db.lock();
    let changes = match conn.execute(
        "UPDATE tickets SET note = ?1 WHERE code = ?2",
        params![note, code],
    ) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[NOTE UPDATE ERROR] {}: {}", code, e);
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "success": false, "message": "Lỗi cơ sở dữ liệu khi lưu ghi chú" })),
            );
        }
    };

    if changes == 1 {
        (
            StatusCode::OK,
            Json(json!({ "success": true, "status": "OK", "code": code, "note": note })),
        )
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "success": false, "message": "Không tìm thấy vé" })),
        )
    }
}

async fn api_delete_single_ticket(
    State(state): State<AppState>,
    AxumPath(raw_code): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    let code = raw_code.trim().to_uppercase();
    if code.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "success": false, "message": "Thiếu mã vé cần xóa" })),
        );
    }

    let mut conn = state.db.lock();
    let existing = get_ticket_by_code(&conn, &code).ok().flatten();
    let Some(existing) = existing else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "success": false, "message": format!("Không tìm thấy vé {}", code) })),
        );
    };

    let res = (|| -> rusqlite::Result<(usize, usize)> {
        let tx = conn.transaction()?;
        let deleted_logs = tx.execute("DELETE FROM scan_log WHERE code = ?1", params![code])?;
        let deleted_tickets = tx.execute("DELETE FROM tickets WHERE code = ?1", params![code])?;
        tx.commit()?;
        Ok((deleted_logs, deleted_tickets))
    })();

    match res {
        Ok((deleted_logs, deleted_tickets)) => {
            println!(
                "[DELETE TICKET] Đã xóa vé {} ({}), {} scan log",
                code,
                existing.name.as_deref().unwrap_or("N/A"),
                deleted_logs
            );
            (
                StatusCode::OK,
                Json(json!({
                    "success": true,
                    "status": "OK",
                    "code": code,
                    "deletedTickets": deleted_tickets,
                    "deletedLogs": deleted_logs,
                    "message": format!("Đã xóa vé {}", code)
                })),
            )
        }
        Err(e) => {
            eprintln!("[DELETE TICKET ERROR] {}: {}", code, e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "success": false, "message": "Lỗi máy chủ khi xóa vé" })),
            )
        }
    }
}

async fn api_clear_all_tickets(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    let total_before: i64 = {
        let conn = state.db.lock();
        conn.query_row("SELECT COUNT(*) FROM tickets", [], |r| r.get(0))
            .unwrap_or(0)
    };

    let mut backup_file: Option<String> = None;
    if total_before > 0 {
        let fname = format!("tickets_backup_before_clear_{}.db", backup_timestamp_now());
        let dest = state.backup_dir.join(&fname);
        let db_clone = state.db.clone();
        let bdir_clone = state.backup_dir.clone();
        let fname_clone = fname.clone();
        let res = tokio::task::spawn_blocking(move || {
            let r = db_clone.backup_to(&dest);
            if r.is_ok() {
                cleanup_old_backups(&bdir_clone, 20);
            }
            r
        })
        .await;

        match res {
            Ok(Ok(())) => {
                println!(
                    "[CLEAR ALL BACKUP] Đã sao lưu an toàn trước khi xóa: {}",
                    fname_clone
                );
                backup_file = Some(fname);
            }
            Ok(Err(e)) => {
                eprintln!(
                    "[CLEAR ALL BACKUP WARN] Không thể tạo backup trước khi xóa: {}",
                    e
                );
            }
            Err(e) => {
                eprintln!("[CLEAR ALL BACKUP WARN] Task backup lỗi: {}", e);
            }
        }
    }

    let mut conn = state.db.lock();
    let wipe_res = (|| -> rusqlite::Result<(usize, usize)> {
        let tx = conn.transaction()?;
        let deleted_logs = tx.execute("DELETE FROM scan_log", [])?;
        let deleted_tickets = tx.execute("DELETE FROM tickets", [])?;
        tx.commit()?;
        Ok((deleted_logs, deleted_tickets))
    })();

    match wipe_res {
        Ok((deleted_logs, deleted_tickets)) => {
            println!(
                "[CLEAR ALL] Đã xóa toàn bộ {} vé và {} lượt quét",
                deleted_tickets, deleted_logs
            );
            let message = if deleted_tickets > 0 {
                format!("Đã xóa toàn bộ {} vé", deleted_tickets)
            } else {
                "Danh sách vé đã trống".to_string()
            };
            (
                StatusCode::OK,
                Json(json!({
                    "success": true,
                    "status": "OK",
                    "deletedTickets": deleted_tickets,
                    "deletedLogs": deleted_logs,
                    "backupFile": backup_file,
                    "message": message
                })),
            )
        }
        Err(e) => {
            eprintln!("[CLEAR ALL ERROR]: {}", e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(
                    json!({ "success": false, "message": "Lỗi máy chủ khi xóa toàn bộ dữ liệu vé" }),
                ),
            )
        }
    }
}

async fn api_import(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let payload = match parse_body_value(&headers, &body) {
        Ok(v) => v,
        Err(err) => return err,
    };
    let content_opt = payload
        .get("content")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let Some(content) = content_opt.filter(|s| !s.trim().is_empty()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "success": false, "message": "File lỗi: Dữ liệu rỗng" })),
        );
    };
    let filename = to_str_opt(payload.get("filename"));
    let db = state.db.clone();

    let res =
        tokio::task::spawn_blocking(move || import_tickets_data(&db, &content, &filename)).await;
    match res {
        Ok(Ok(result)) => (
            StatusCode::OK,
            Json(serde_json::to_value(result).unwrap_or_else(|_| json!({ "success": true }))),
        ),
        Ok(Err(err)) => {
            eprintln!("[IMPORT ERROR] {}", err);
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "success": false, "message": format!("File lỗi: {}", err) })),
            )
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "success": false, "message": format!("File lỗi: {}", e) })),
        ),
    }
}

async fn api_search(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let keyword = q.get("q").map(|s| s.trim()).unwrap_or("");
    if keyword.is_empty() {
        return (StatusCode::OK, Json(json!([])));
    }

    let pat = format!("%{}%", keyword);
    let conn = state.db.lock();
    let mut stmt = match conn.prepare(
        "SELECT code, name, phone, email, order_id, label, type, status, checked_in, checked_at, gate, issued_at, note
         FROM tickets
         WHERE code LIKE ?1 OR name LIKE ?1 OR phone LIKE ?1 OR order_id LIKE ?1
         ORDER BY checked_in ASC, name ASC
         LIMIT 20",
    ) {
        Ok(s) => s,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            );
        }
    };

    let rows = match stmt.query_map(params![pat], |r| {
        Ok(json!({
            "code": r.get::<_, String>(0)?,
            "name": r.get::<_, Option<String>>(1)?,
            "phone": r.get::<_, Option<String>>(2)?,
            "email": r.get::<_, Option<String>>(3)?,
            "order_id": r.get::<_, Option<String>>(4)?,
            "label": r.get::<_, Option<String>>(5)?,
            "type": r.get::<_, Option<String>>(6)?,
            "status": r.get::<_, Option<String>>(7)?,
            "checked_in": r.get::<_, i64>(8)?,
            "checked_at": r.get::<_, Option<String>>(9)?,
            "gate": r.get::<_, Option<String>>(10)?,
            "issued_at": r.get::<_, Option<String>>(11)?,
            "note": r.get::<_, Option<String>>(12)?
        }))
    }) {
        Ok(it) => it.flatten().collect::<Vec<_>>(),
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            );
        }
    };

    (StatusCode::OK, Json(Value::Array(rows)))
}

async fn api_undo(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let payload = match parse_body_value(&headers, &body) {
        Ok(v) => v,
        Err(err) => return err,
    };
    let clean_code = to_str_opt(payload.get("code")).to_uppercase();
    if clean_code.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "status": "ERROR", "message": "Mã vé không hợp lệ" })),
        );
    }

    let now = vietnam_iso_now();
    match run_undo_tx(&state.db, &clean_code, "Thủ công", &now) {
        Ok(1) => {
            println!("[UNDO] Đã hoàn tác check-in vé: {}", clean_code);
            (
                StatusCode::OK,
                Json(json!({
                    "status": "OK",
                    "message": format!("Đã hoàn tác vé {} thành công", clean_code)
                })),
            )
        }
        _ => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "status": "ERROR", "message": "Vé chưa check-in hoặc không tìm thấy" })),
        ),
    }
}

async fn api_export(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let format = q
        .get("format")
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "json".to_string());

    let db = state.db.clone();
    let res = tokio::task::spawn_blocking(move || export_data(&db)).await;

    match res {
        Ok(Ok(bundle)) => {
            if format == "csv" {
                (
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                        (
                            header::CONTENT_DISPOSITION,
                            "attachment; filename=\"tickets_export.csv\"",
                        ),
                    ],
                    bundle.csv_string,
                )
                    .into_response()
            } else {
                (
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, "application/json; charset=utf-8"),
                        (
                            header::CONTENT_DISPOSITION,
                            "attachment; filename=\"tickets_export.json\"",
                        ),
                    ],
                    bundle.json_string,
                )
                    .into_response()
            }
        }
        Ok(Err(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn api_backup_download(State(state): State<AppState>) -> Response {
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = BACKUP_DOWNLOAD_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp_file = state
        .backup_dir
        .join(format!("manual_download_{}_{}.db", ts_ms, seq));

    let db = state.db.clone();
    let temp_clone = temp_file.clone();
    let res = tokio::task::spawn_blocking(move || {
        db.backup_to(&temp_clone)?;
        let data =
            fs::read(&temp_clone).map_err(|e| format!("Không đọc được file backup tạm: {}", e))?;
        let _ = fs::remove_file(&temp_clone);
        Ok::<Vec<u8>, String>(data)
    })
    .await;

    match res {
        Ok(Ok(bytes)) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/octet-stream"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"tickets.db\"",
                ),
            ],
            bytes,
        )
            .into_response(),
        Ok(Err(e)) => {
            let _ = fs::remove_file(&temp_file);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e })),
            )
                .into_response()
        }
        Err(e) => {
            let _ = fs::remove_file(&temp_file);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            )
                .into_response()
        }
    }
}

async fn api_admin_tickets(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let filter = q
        .get("filter")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("all");
    let search = q.get("search").map(|s| s.trim()).unwrap_or("");
    let limit: i64 = q
        .get("limit")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(100)
        .clamp(1, 500);
    let offset: i64 = q
        .get("offset")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);

    let (where_sql, base_params) = build_filter_clause(filter, search);
    let conn = state.db.lock();

    let count_sql = format!("SELECT COUNT(*) AS total FROM tickets {}", where_sql);
    let total: i64 = match conn.query_row(&count_sql, params_from_iter(base_params.iter()), |r| {
        r.get(0)
    }) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            );
        }
    };

    let data_sql = format!(
        "SELECT code, name, phone, email, order_id, label, type, status, checked_in, checked_at, gate, issued_at, note
         FROM tickets
         {}
         ORDER BY checked_at DESC, order_id ASC, code ASC
         LIMIT ? OFFSET ?",
        where_sql
    );
    let mut data_params = base_params;
    data_params.push(SqlValue::Integer(limit));
    data_params.push(SqlValue::Integer(offset));

    let items = match conn.prepare(&data_sql) {
        Ok(mut stmt) => match stmt.query_map(params_from_iter(data_params.iter()), |r| {
            Ok(json!({
                "code": r.get::<_, String>(0)?,
                "name": r.get::<_, Option<String>>(1)?,
                "phone": r.get::<_, Option<String>>(2)?,
                "email": r.get::<_, Option<String>>(3)?,
                "order_id": r.get::<_, Option<String>>(4)?,
                "label": r.get::<_, Option<String>>(5)?,
                "type": r.get::<_, Option<String>>(6)?,
                "status": r.get::<_, Option<String>>(7)?,
                "checked_in": r.get::<_, i64>(8)?,
                "checked_at": r.get::<_, Option<String>>(9)?,
                "gate": r.get::<_, Option<String>>(10)?,
                "issued_at": r.get::<_, Option<String>>(11)?,
                "note": r.get::<_, Option<String>>(12)?
            }))
        }) {
            Ok(it) => it.flatten().collect::<Vec<_>>(),
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": e.to_string() })),
                );
            }
        },
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            );
        }
    };

    (
        StatusCode::OK,
        Json(json!({
            "total": total,
            "limit": limit,
            "offset": offset,
            "items": items
        })),
    )
}

fn format_primary_url(primary_ip: &str, active_port: u16) -> String {
    if active_port == 443 {
        format!("https://{}", primary_ip)
    } else {
        format!("https://{}:{}", primary_ip, active_port)
    }
}

async fn api_system_info(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    let primary_ip = tls::get_primary_ip();
    let all_ips = tls::get_lan_ips();
    let active_port = state.active_port.load(Ordering::Relaxed);
    let primary_url = format_primary_url(&primary_ip, active_port);

    match qr::to_png_data_url(&primary_url, 320, 2) {
        Ok(qr_data_url) => (
            StatusCode::OK,
            Json(json!({
                "primaryIp": primary_ip,
                "primaryUrl": primary_url,
                "port": active_port,
                "allIps": all_ips,
                "hostname": tls::get_hostname(),
                "qrDataUrl": qr_data_url
            })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e })),
        ),
    }
}

async fn page_qr(State(state): State<AppState>) -> Response {
    let primary_ip = tls::get_primary_ip();
    let active_port = state.active_port.load(Ordering::Relaxed);
    let primary_url = format_primary_url(&primary_ip, active_port);

    match qr::to_png_data_url(&primary_url, 380, 2) {
        Ok(qr_data_url) => Html(render_qr_page(&qr_data_url, &primary_url)).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Lỗi tạo mã QR: {}", e),
        )
            .into_response(),
    }
}

fn render_qr_page(qr_data_url: &str, primary_url: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
<html lang="vi">
<head>
  <meta charset="UTF-8">
  <meta name="viewport" content="width=device-width, initial-scale=1.0">
  <title>Mã QR Soát Vé - Hùng Vương Concert: GAME ON</title>
  <style>
    * {{ box-sizing: border-box; margin: 0; padding: 0; }}
    body {{
      font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
      background: #FCF1F2;
      color: #2D1618;
      display: flex;
      flex-direction: column;
      min-height: 100vh;
    }}
    header {{
      background: #AF1C2B;
      color: #FFFFFF;
      padding: 16px 32px;
      display: flex;
      justify-content: space-between;
      align-items: center;
      position: relative;
      overflow: hidden;
    }}
    header::before, header::after {{
      content: '';
      position: absolute;
      top: 0; bottom: 0; width: 110px;
      pointer-events: none;
      background-image:
        linear-gradient(45deg, rgba(120, 12, 24, 0.32) 25%, transparent 25%),
        linear-gradient(-45deg, rgba(120, 12, 24, 0.32) 25%, transparent 25%),
        linear-gradient(45deg, transparent 75%, rgba(120, 12, 24, 0.32) 75%),
        linear-gradient(-45deg, transparent 75%, rgba(120, 12, 24, 0.32) 75%);
      background-size: 24px 24px;
      background-position: 0 0, 0 12px, 12px -12px, -12px 0;
    }}
    header::before {{ left: 0; -webkit-mask-image: linear-gradient(to right, rgba(0,0,0,0.95), transparent); mask-image: linear-gradient(to right, rgba(0,0,0,0.95), transparent); }}
    header::after {{ right: 0; -webkit-mask-image: linear-gradient(to left, rgba(0,0,0,0.95), transparent); mask-image: linear-gradient(to left, rgba(0,0,0,0.95), transparent); }}
    .brand {{ position: relative; z-index: 1; }}
    .brand-sub {{ font-size: 11px; font-weight: 600; letter-spacing: 1.4px; color: rgba(255,255,255,0.92); text-transform: uppercase; }}
    .brand-main {{ font-size: 24px; font-weight: 900; letter-spacing: 1px; line-height: 1.1; }}
    .main-wrap {{
      flex: 1;
      display: flex;
      align-items: center;
      justify-content: center;
      padding: 24px 16px;
    }}
    .card {{
      background: #FFFFFF;
      padding: 32px 24px;
      border-radius: 16px;
      border: 1px solid #E2C4C7;
      box-shadow: 0 8px 28px rgba(175, 28, 43, 0.08);
      max-width: 440px;
      width: 100%;
      text-align: center;
    }}
    h1 {{
      font-size: 20px;
      color: #AF1C2B;
      margin-bottom: 6px;
      font-weight: 800;
      text-transform: uppercase;
      letter-spacing: 0.4px;
    }}
    p.sub {{
      font-size: 14px;
      color: #785A5E;
      margin-bottom: 20px;
    }}
    .qr-box {{
      background: #FCF5F6;
      padding: 16px;
      border-radius: 14px;
      border: 2px solid #F3D1D5;
      display: inline-block;
      margin-bottom: 20px;
    }}
    .qr-box img {{
      width: 260px;
      height: 260px;
      display: block;
    }}
    .url-badge {{
      background: #FCF1F2;
      border: 1px solid #E2C4C7;
      color: #AF1C2B;
      padding: 10px 16px;
      border-radius: 10px;
      font-family: monospace;
      font-size: 15px;
      font-weight: 700;
      word-break: break-all;
      margin-bottom: 16px;
    }}
    .hint {{
      font-size: 13px;
      color: #5A3A3E;
      line-height: 1.5;
    }}
    .links {{
      margin-top: 20px;
      display: flex;
      gap: 12px;
      justify-content: center;
    }}
    .btn {{
      color: #FFFFFF;
      background: #AF1C2B;
      text-decoration: none;
      padding: 10px 20px;
      border-radius: 10px;
      font-size: 14px;
      font-weight: 600;
    }}
    .btn:hover {{ background: #8F1421; }}
  </style>
</head>
<body>
  <header>
    <div class="brand">
      <div class="brand-sub">HÙNG VƯƠNG CONCERT</div>
      <div class="brand-main">GAME ON</div>
    </div>
  </header>
  <div class="main-wrap">
    <div class="card">
      <h1>KẾT NỐI CỔNG SOÁT VÉ LAN</h1>
      <p class="sub">Mở Camera điện thoại quét mã dưới đây để vào Soát Vé</p>
      <div class="qr-box">
        <img src="{qr_data_url}" alt="QR Soat Ve">
      </div>
      <div class="url-badge">{primary_url}</div>
      <div class="hint">
        👉 Chỉ cần kết nối Wi-Fi sự kiện rồi quét mã QR ở trên.<br>
        Không cần gõ địa chỉ IP!
      </div>
      <div class="links">
        <a href="/" class="btn">Vào Cổng Soát Vé</a>
      </div>
    </div>
  </div>
</body>
</html>"#,
        qr_data_url = qr_data_url,
        primary_url = primary_url
    )
}

// ---------------------------------------------------------------------------
// SERVER STARTUP & LIFECYCLE
// ---------------------------------------------------------------------------

fn open_browser(url: &str) {
    let should_open = match std::env::var("OPEN_BROWSER").ok().as_deref() {
        Some("1") | Some("true") | Some("TRUE") => true,
        Some("0") | Some("false") | Some("FALSE") => false,
        // Khi nhấp đúp chạy trực tiếp file soatve.exe trên Windows, tự động mở trình duyệt
        _ => cfg!(target_os = "windows"),
    };
    if !should_open {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }
}

fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6
                    .to_ipv4_mapped()
                    .map(|v4| v4.is_loopback())
                    .unwrap_or(false)
        }
    }
}

fn bind_with_fallback(candidates: &[u16]) -> Result<(StdTcpListener, u16), std::io::Error> {
    let mut last_err = None;
    for (idx, &port) in candidates.iter().enumerate() {
        match StdTcpListener::bind(("0.0.0.0", port)) {
            Ok(listener) => {
                let actual_port = listener.local_addr()?.port();
                return Ok((listener, actual_port));
            }
            Err(err) => {
                let is_retryable = matches!(
                    err.kind(),
                    std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied
                );
                if is_retryable && idx + 1 < candidates.len() {
                    let next = candidates[idx + 1];
                    let next_label = if next == 0 {
                        "ngẫu nhiên".to_string()
                    } else {
                        next.to_string()
                    };
                    println!(
                        "[!] Cổng HTTPS {} không khả dụng ({}), tự động thử cổng {}...",
                        port,
                        err.kind(),
                        next_label
                    );
                    last_err = Some(err);
                } else {
                    return Err(err);
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::AddrNotAvailable, "ALL_PORTS_FAILED")
    }))
}

/// Xây dựng URL chuyển hướng HTTP -> HTTPS an toàn cho client LAN (hỗ trợ IPv4/IPv6, chống Host injection)
pub fn build_https_redirect_location(
    host_header: Option<&str>,
    fallback_host: &str,
    port_part: &str,
    path_and_query: &str,
) -> String {
    let sanitized_host = host_header
        .map(str::trim)
        .and_then(|h| {
            if h.is_empty() {
                return None;
            }
            let host_only = if h.starts_with('[') {
                // IPv6 literal: "[fe80::1]:80" -> "[fe80::1]"
                let end = h.find(']')?;
                &h[..=end]
            } else {
                h.split(':').next().unwrap_or(h)
            };
            let valid = !host_only.is_empty()
                && host_only.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'[' | b']' | b':')
                });
            if valid {
                Some(host_only)
            } else {
                None
            }
        })
        .unwrap_or(fallback_host);

    let safe_pq = if path_and_query.starts_with('/') {
        path_and_query
    } else {
        "/"
    };

    format!("https://{}{}{}", sanitized_host, port_part, safe_pq)
}

async fn wait_shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        let mut sighup = signal(SignalKind::hangup()).ok();
        tokio::select! {
            _ = async {
                if let Some(ref mut s) = sigterm { s.recv().await; } else { std::future::pending::<()>().await; }
            } => {},
            _ = async {
                if let Some(ref mut s) = sighup { s.recv().await; } else { std::future::pending::<()>().await; }
            } => {},
        }
    };

    #[cfg(windows)]
    let terminate = async {
        use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_shutdown};
        let mut cbreak = ctrl_break().ok();
        let mut cclose = ctrl_close().ok();
        let mut cshutdown = ctrl_shutdown().ok();
        tokio::select! {
            _ = async {
                if let Some(ref mut s) = cbreak { s.recv().await; } else { std::future::pending::<()>().await; }
            } => {},
            _ = async {
                if let Some(ref mut s) = cclose { s.recv().await; } else { std::future::pending::<()>().await; }
            } => {},
            _ = async {
                if let Some(ref mut s) = cshutdown { s.recv().await; } else { std::future::pending::<()>().await; }
            } => {},
        }
    };

    #[cfg(all(not(unix), not(windows)))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

pub async fn run_server() -> Result<(), String> {
    let base_dir = resolve_base_dir();
    let data_dir = default_data_dir(&base_dir);
    let backup_dir = data_dir.join("backup");
    let certs_dir = base_dir.join("certs");
    let candidate_public = base_dir.join("public");
    let public_dir = candidate_public.is_dir().then_some(candidate_public);
    let db_path = resolve_db_path(&base_dir);

    fs::create_dir_all(&data_dir).map_err(|e| format!("Không tạo được data/: {}", e))?;
    fs::create_dir_all(&backup_dir).map_err(|e| format!("Không tạo được data/backup/: {}", e))?;

    let explicit_port = std::env::var("PORT").ok().filter(|s| !s.trim().is_empty());
    let configured_port: u16 = explicit_port
        .as_deref()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(443);
    let http_port: u16 = std::env::var("HTTP_PORT")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(80);

    let candidate_ports: Vec<u16> = if explicit_port.is_some() {
        vec![configured_port]
    } else {
        vec![configured_port, 8443, 9443, 3443, 0]
    };

    let primary_ip = tls::get_primary_ip();
    let all_ips = tls::get_lan_ips();

    // Kiểm tra xem đã có server soát vé chạy chưa (chống mở 2 cửa sổ)
    if let Some(running_port) = tls::probe_running_server(&candidate_ports, APP_ID).await {
        let running_url = format_primary_url(&primary_ip, running_port);
        println!(
            "\n[!] HỆ THỐNG SOÁT VÉ ĐANG CHẠY Ở MỘT CỬA SỔ KHÁC ({}).",
            running_url
        );
        println!("[!] Không mở thêm bản mới. Đang mở lại trang quản lý trên trình duyệt...\n");
        let local_url = if http_port == 80 {
            "http://localhost/".to_string()
        } else {
            format!("http://localhost:{}/", http_port)
        };
        open_browser(&local_url);
        return Ok(());
    }

    // Đảm bảo chứng chỉ SSL tương thích IP LAN hiện tại
    tls::ensure_ssl_cert(&certs_dir, &primary_ip, &all_ips)?;
    let tls_config = tls::load_tls_config(&certs_dir)?;
    let tls_acceptor = TlsAcceptor::from(tls_config);

    // Mở SQLite WAL
    let db = Db::open(&db_path)?;

    // Bind cổng HTTPS (có fallback)
    let (std_https_listener, active_port) = match bind_with_fallback(&candidate_ports) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[!] KHÔNG MỞ ĐƯỢC CỔNG HTTPS {}: {}", configured_port, e);
            if e.kind() == std::io::ErrorKind::AddrInUse {
                eprintln!(
                    "[!] Có thể server đang chạy ở cửa sổ khác. Hãy tắt cửa sổ đó rồi chạy lại."
                );
            } else if e.kind() == std::io::ErrorKind::PermissionDenied {
                eprintln!(
                    "[!] Cần chạy với quyền Administrator/sudo để dùng cổng {}, hoặc đặt PORT=8443.",
                    configured_port
                );
            }
            db.close_cleanly();
            return Err(e.to_string());
        }
    };
    std_https_listener
        .set_nonblocking(true)
        .map_err(|e| format!("Lỗi cấu hình nonblocking HTTPS socket: {}", e))?;
    let https_listener = TcpListener::from_std(std_https_listener)
        .map_err(|e| format!("Lỗi chuyển đổi HTTPS listener: {}", e))?;

    let active_port_arc = Arc::new(AtomicU16::new(active_port));
    let state = AppState {
        db: db.clone(),
        backup_dir: backup_dir.clone(),
        active_port: active_port_arc,
        public_dir,
    };
    let router = build_router(state);

    let (shutdown_tx, mut shutdown_rx_https) = watch::channel(false);
    let mut shutdown_rx_backup = shutdown_tx.subscribe();

    // Task sao lưu tự động mỗi 5 phút (giữ tối đa 20 bản)
    let backup_db = db.clone();
    let backup_dir_task = backup_dir.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(5 * 60));
        interval.tick().await; // bỏ qua tick ngay lập tức lúc khởi động (giống setInterval)
        loop {
            tokio::select! {
                _ = shutdown_rx_backup.changed() => break,
                _ = interval.tick() => {
                    let fname = format!("tickets_backup_{}.db", backup_timestamp_now());
                    let fpath = backup_dir_task.join(&fname);
                    let db_c = backup_db.clone();
                    let dir_c = backup_dir_task.clone();
                    let fname_c = fname.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        match db_c.backup_to(&fpath) {
                            Ok(()) => {
                                println!("[BACKUP] Tự động sao lưu thành công: {}", fname_c);
                                cleanup_old_backups(&dir_c, 20);
                            }
                            Err(e) => {
                                eprintln!("[BACKUP ERROR] Lỗi tự động sao lưu: {}", e);
                            }
                        }
                    }).await;
                }
            }
        }
    });

    // Vòng lặp nhận kết nối HTTPS
    let https_router = router.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown_rx_https.changed() => break,
                accept_res = https_listener.accept() => {
                    let (tcp_stream, _peer) = match accept_res {
                        Ok(v) => v,
                        Err(e) => {
                            eprintln!("[!] Lỗi nhận kết nối HTTPS: {}", e);
                            continue;
                        }
                    };
                    let _ = tcp_stream.set_nodelay(true);
                    let acceptor = tls_acceptor.clone();
                    let svc = TowerToHyperService::new(https_router.clone());
                    tokio::spawn(async move {
                        let Ok(tls_stream) = acceptor.accept(tcp_stream).await else {
                            // Bỏ qua lỗi handshake (điện thoại hủy cảnh báo tự ký hoặc probe)
                            return;
                        };
                        let io = TokioIo::new(tls_stream);
                        let _ = HyperAutoBuilder::new(TokioExecutor::new())
                            .serve_connection_with_upgrades(io, svc)
                            .await;
                    });
                }
            }
        }
    });

    let port_part = if active_port == 443 {
        String::new()
    } else {
        format!(":{}", active_port)
    };
    let primary_url = format_primary_url(&primary_ip, active_port);
    let qr_page_url = format!("{}/qr", primary_url);

    println!("\n=====================================================================");
    println!("🎉 HÙNG VƯƠNG CONCERT: GAME ON - CỔNG SOÁT VÉ LAN ĐÃ SẴN SÀNG! (RUST)");
    println!("=====================================================================");
    println!("[📶 MẠNG LAN TỰ ĐỘNG - KHÔNG CẦN INTERNET, KHÔNG CẦN CÀI IP TĨNH]");
    if active_port != configured_port {
        println!(
            "[⚡] Đã tự động chuyển sang cổng HTTPS dự phòng: {}",
            active_port
        );
    }
    println!("[*] IP Máy chủ phát hiện được: {}", primary_ip);
    println!("[*] Link Cổng Soát Vé:         {}", primary_url);
    println!("---------------------------------------------------------------------");
    println!("📱 MÃ QR DÀNH CHO ĐIỆN THOẠI NHÂN VIÊN (BẬT CAMERA QUÉT ĐỂ VÀO NGAY):");
    match qr::to_terminal_string(&primary_url) {
        Ok(qr_str) => println!("{}", qr_str),
        Err(_) => println!("[QR Error]: Không render được QR terminal."),
    }
    println!("👉 Nhân viên chỉ cần mở Camera điện thoại quét mã QR ở trên để vào!");
    println!("👉 Hoặc mở màn hình chia sẻ QR to: {}", qr_page_url);
    if all_ips.len() > 1 {
        println!("[*] Các IP phụ khác trên máy: {}", all_ips.join(", "));
    }
    println!("=====================================================================\n");

    // HTTP server: localhost phục vụ trực tiếp (không cảnh báo SSL), LAN chuyển hướng 301 -> HTTPS
    match TcpListener::bind(("0.0.0.0", http_port)).await {
        Ok(http_listener) => {
            let local_url = if http_port == 80 {
                "http://localhost/".to_string()
            } else {
                format!("http://localhost:{}/", http_port)
            };
            println!(
                "[+] HTTP Port {} đang tự động chuyển hướng sang {}",
                http_port, primary_url
            );
            println!(
                "[+] Trang quản lý trên chính máy này (không cảnh báo chứng chỉ): {}",
                local_url
            );
            open_browser(&local_url);

            let mut shutdown_rx_http = shutdown_tx.subscribe();
            let http_router = router.clone();
            let primary_ip_redirect = primary_ip.clone();
            let port_part_redirect = port_part.clone();

            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = shutdown_rx_http.changed() => break,
                        accept_res = http_listener.accept() => {
                            let (tcp_stream, peer_addr): (_, SocketAddr) = match accept_res {
                                Ok(v) => v,
                                Err(_) => continue,
                            };
                            let _ = tcp_stream.set_nodelay(true);
                            let io = TokioIo::new(tcp_stream);
                            if is_loopback_ip(peer_addr.ip()) {
                                let svc = TowerToHyperService::new(http_router.clone());
                                tokio::spawn(async move {
                                    let _ = HyperAutoBuilder::new(TokioExecutor::new())
                                        .serve_connection_with_upgrades(io, svc)
                                        .await;
                                });
                            } else {
                                let fallback_host = primary_ip_redirect.clone();
                                let pp = port_part_redirect.clone();
                                tokio::spawn(async move {
                                    let redirect_svc = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                                        let host_opt = req
                                            .headers()
                                            .get(header::HOST)
                                            .and_then(|v| v.to_str().ok());
                                        let path_and_query = req
                                            .uri()
                                            .path_and_query()
                                            .map(|pq| pq.as_str())
                                            .unwrap_or("/");
                                        let target = build_https_redirect_location(
                                            host_opt,
                                            &fallback_host,
                                            &pp,
                                            path_and_query,
                                        );
                                        let loc = HeaderValue::from_str(&target).unwrap_or_else(|_| {
                                            HeaderValue::from_str(&format!("https://{}{}/", fallback_host, pp))
                                                .unwrap_or_else(|_| HeaderValue::from_static("https://127.0.0.1/"))
                                        });
                                        let mut resp = hyper::Response::new(axum::body::Body::empty());
                                        *resp.status_mut() = StatusCode::MOVED_PERMANENTLY;
                                        resp.headers_mut().insert(header::LOCATION, loc);
                                        async move { Ok::<_, std::convert::Infallible>(resp) }
                                    });
                                    let _ = HyperAutoBuilder::new(TokioExecutor::new())
                                        .serve_connection(io, redirect_svc)
                                        .await;
                                });
                            }
                        }
                    }
                }
            });
        }
        Err(e) => {
            println!(
                "[NOTE] Cổng HTTP {} không khả dụng ({}), truy cập trực tiếp bằng {}",
                http_port, e, primary_url
            );
            open_browser(&primary_url);
        }
    }

    // Chờ tín hiệu dừng an toàn (Ctrl+C / SIGTERM / SIGHUP)
    wait_shutdown_signal().await;
    println!("\n[!] Đang dừng máy chủ và đóng kết nối cơ sở dữ liệu...");
    let _ = shutdown_tx.send(true);
    db.close_cleanly();
    println!("[+] Đã đóng SQLite an toàn. Tạm biệt!");
    Ok(())
}
