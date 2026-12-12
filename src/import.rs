//! import.rs - Nhập danh sách vé từ JSON hoặc CSV vào SQLite
//! Sự kiện: Hùng Vương Concert: GAME ON

use crate::db::{vietnam_iso_from_ms, Db};
use rusqlite::params;
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

const VALID_ALIASES: &[&str] = &[
    "VALID",
    "HỢP LỆ",
    "HOP LE",
    "ACTIVE",
    "APPROVED",
    "PAID",
    "COMPLETED",
    "SUCCESS",
    "CONFIRMED",
];

const CANCELLED_ALIASES: &[&str] = &[
    "CANCELLED",
    "CANCELED",
    "ĐÃ HỦY",
    "DA HUY",
    "HỦY",
    "HUY",
    "ĐÃ HUỶ",
    "HUỶ",
    "REFUNDED",
    "HOÀN TIỀN",
    "ĐÃ HOÀN TIỀN",
    "REJECTED",
    "FAILED",
    "EXPIRED",
    "VOID",
];

#[derive(Debug, Clone, Serialize)]
pub struct DbStats {
    pub total: i64,
    pub checked: i64,
    pub not_valid: i64,
    pub remaining: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub success: bool,
    pub count_total: usize,
    pub count_checked_in: usize,
    pub count_not_valid: usize,
    pub db_stats: DbStats,
    pub message: String,
}

/// Chuyển mọi kiểu giá trị JSON về chuỗi đã trim ("" nếu null/array/object)
pub fn to_str(val: &Value) -> String {
    match val {
        Value::Null => String::new(),
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Array(_) | Value::Object(_) => String::new(),
    }
}

pub fn to_str_opt(val: Option<&Value>) -> String {
    val.map(to_str).unwrap_or_default()
}

/// Lấy giá trị chuỗi đầu tiên không rỗng trong danh sách
pub fn first_str(vals: &[Option<&Value>]) -> String {
    for v in vals {
        let s = to_str_opt(*v);
        if !s.is_empty() {
            return s;
        }
    }
    String::new()
}

/// Hiểu đúng trạng thái đã check-in: true, 1, "true", "1", "yes", "x", "đã soát"...
/// Chuỗi "false" / "0" / "chưa soát" phải là CHƯA check-in.
pub fn to_bool(val: &Value) -> bool {
    match val {
        Value::Bool(b) => *b,
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i == 1
            } else if let Some(u) = n.as_u64() {
                u == 1
            } else if let Some(f) = n.as_f64() {
                (f - 1.0).abs() < f64::EPSILON
            } else {
                false
            }
        }
        _ => {
            let s = to_str(val).to_lowercase();
            if s.is_empty() {
                return false;
            }
            if matches!(s.as_str(), "1" | "true" | "yes" | "y" | "x" | "có" | "co") {
                return true;
            }
            if s.starts_with("chưa")
                || s.starts_with("chua")
                || s.starts_with("không")
                || s.starts_with("khong")
            {
                return false;
            }
            s.starts_with("đã") || s.starts_with("da ")
        }
    }
}

/// Chuẩn hóa trạng thái vé về VALID / CANCELLED / giá trị gốc (viết hoa)
pub fn normalize_status(val: &Value) -> String {
    let raw = to_str(val);
    let collapsed = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_uppercase();
    if collapsed.is_empty() || VALID_ALIASES.contains(&collapsed.as_str()) {
        return "VALID".to_string();
    }
    if CANCELLED_ALIASES.contains(&collapsed.as_str()) {
        return "CANCELLED".to_string();
    }
    collapsed
}

/// Số điện thoại bị Excel/JSON lưu dạng số sẽ mất số 0 đầu (912345678 -> 0912345678)
pub fn normalize_phone(val: &Value) -> String {
    let s = to_str(val);
    let bytes = s.as_bytes();
    if bytes.len() == 9
        && (b'1'..=b'9').contains(&bytes[0])
        && bytes.iter().all(|b| b.is_ascii_digit())
    {
        return format!("0{}", s);
    }
    s
}

fn parse_time_part(s: &str) -> Option<(u32, u32, u32)> {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 2 && parts.len() != 3 {
        return None;
    }
    if parts[0].is_empty() || parts[0].len() > 2 || parts[1].len() != 2 {
        return None;
    }
    if parts.len() == 3 && parts[2].len() != 2 {
        return None;
    }
    let hh: u32 = parts[0].parse().ok()?;
    let mi: u32 = parts[1].parse().ok()?;
    let ss: u32 = if parts.len() == 3 {
        parts[2].parse().ok()?
    } else {
        0
    };
    Some((hh, mi, ss))
}

fn parse_dmy_part(s: &str) -> Option<(u32, u32, u32)> {
    let parts: Vec<&str> = s.split('/').collect();
    if parts.len() != 3 {
        return None;
    }
    if parts[0].is_empty()
        || parts[0].len() > 2
        || parts[1].is_empty()
        || parts[1].len() > 2
        || parts[2].len() != 4
    {
        return None;
    }
    let dd: u32 = parts[0].parse().ok()?;
    let mm: u32 = parts[1].parse().ok()?;
    let yyyy: u32 = parts[2].parse().ok()?;
    Some((dd, mm, yyyy))
}

fn is_ymd_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(|c| c.is_ascii_digit())
        && b[5..7].iter().all(|c| c.is_ascii_digit())
        && b[8..10].iter().all(|c| c.is_ascii_digit())
}

fn value_as_f64(val: Option<&Value>) -> Option<f64> {
    match val? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Quy đổi rawTime (epoch ms/s), createdAtText ("18:29 28/11/2026"), hoặc dateKey sang ISO UTC+7
pub fn format_order_timestamp(obj: &Map<String, Value>) -> Option<String> {
    if let Some(raw_num) = value_as_f64(obj.get("rawTime")) {
        if raw_num.is_finite() && raw_num > 1_000_000_000.0 {
            let ms = if raw_num < 100_000_000_000.0 {
                (raw_num * 1000.0) as i64
            } else {
                raw_num as i64
            };
            if let Some(iso) = vietnam_iso_from_ms(ms) {
                return Some(iso);
            }
        }
    }

    let created_text = first_str(&[
        obj.get("createdAtText"),
        obj.get("createdAt"),
        obj.get("created_at"),
    ]);
    if !created_text.is_empty() {
        let tokens: Vec<&str> = created_text.split_whitespace().collect();
        if tokens.len() == 2 {
            // HH:MM[:SS] DD/MM/YYYY
            if let (Some((hh, mi, ss)), Some((dd, mm, yyyy))) =
                (parse_time_part(tokens[0]), parse_dmy_part(tokens[1]))
            {
                return Some(format!(
                    "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+07:00",
                    yyyy, mm, dd, hh, mi, ss
                ));
            }
            // DD/MM/YYYY HH:MM[:SS]
            if let (Some((dd, mm, yyyy)), Some((hh, mi, ss))) =
                (parse_dmy_part(tokens[0]), parse_time_part(tokens[1]))
            {
                return Some(format!(
                    "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+07:00",
                    yyyy, mm, dd, hh, mi, ss
                ));
            }
        } else if tokens.len() == 1 {
            // DD/MM/YYYY
            if let Some((dd, mm, yyyy)) = parse_dmy_part(tokens[0]) {
                return Some(format!("{:04}-{:02}-{:02}T00:00:00+07:00", yyyy, mm, dd));
            }
        }
        return Some(created_text);
    }

    let date_key = first_str(&[obj.get("dateKey")]);
    if is_ymd_date(&date_key) {
        let hh = match value_as_f64(obj.get("hourOfDay")) {
            Some(h) if h.fract() == 0.0 && (0.0..=23.0).contains(&h) => {
                format!("{:02}", h as u32)
            }
            _ => "00".to_string(),
        };
        return Some(format!("{}T{}:00:00+07:00", date_key, hh));
    }

    None
}

fn extract_unmasked_codes(arr_val: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(arr)) = arr_val else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for c in arr {
        let raw = match c {
            Value::Object(m) => first_str(&[m.get("ticketCode"), m.get("code")]),
            _ => to_str(c),
        };
        let code = raw.trim().to_uppercase();
        if !code.is_empty() && !code.contains('*') && seen.insert(code.clone()) {
            out.push(code);
        }
    }
    out
}

fn has_order_ticket_arrays(obj: &Map<String, Value>) -> bool {
    matches!(obj.get("realTicketCodes"), Some(Value::Array(_)))
        || matches!(obj.get("ticketCodes"), Some(Value::Array(_)))
        || matches!(obj.get("maskedTickets"), Some(Value::Array(_)))
}

/// Mở rộng cấu trúc Order (chứa realTicketCodes / ticketCodes / maskedTickets) thành từng vé
fn expand_order_items(items: Vec<Value>) -> Vec<Value> {
    let mut result = Vec::new();
    for item in items {
        let Value::Object(obj) = item else {
            continue;
        };

        if !first_str(&[obj.get("ticketCode"), obj.get("code")]).is_empty() {
            result.push(Value::Object(obj));
            continue;
        }

        if has_order_ticket_arrays(&obj) {
            let real_codes = extract_unmasked_codes(obj.get("realTicketCodes"));
            let codes = if !real_codes.is_empty() {
                real_codes
            } else {
                extract_unmasked_codes(obj.get("ticketCodes"))
            };
            if codes.is_empty() {
                continue;
            }

            let qty_num: Option<usize> = match obj.get("quantity") {
                Some(Value::Number(n)) => n.as_u64().map(|u| u as usize).or_else(|| {
                    n.as_f64()
                        .filter(|f| f.is_finite() && *f >= 1.0)
                        .map(|f| f as usize)
                }),
                Some(Value::String(s)) => {
                    let digits: String = s
                        .trim()
                        .chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect();
                    digits.parse::<usize>().ok()
                }
                _ => None,
            };
            let total_qty = codes.len().max(qty_num.filter(|&q| q > 0).unwrap_or(1));
            let order_id = first_str(&[obj.get("orderId"), obj.get("order_id"), obj.get("id")]);
            let issued_at_str = first_str(&[obj.get("issuedAt"), obj.get("issued_at")]);
            let issued_at = if !issued_at_str.is_empty() {
                Some(issued_at_str)
            } else {
                format_order_timestamp(&obj)
            };
            let note = first_str(&[obj.get("note"), obj.get("notes"), obj.get("ghiChu")]);
            let existing_label = first_str(&[obj.get("ticketLabel"), obj.get("label")]);
            let existing_type = first_str(&[
                obj.get("ticketTypeName"),
                obj.get("type"),
                obj.get("ticketType"),
            ]);
            let type_name = if existing_type.is_empty() {
                "Vé Sự Kiện".to_string()
            } else {
                existing_type
            };

            for (idx, ticket_code) in codes.into_iter().enumerate() {
                let mut expanded = obj.clone();
                expanded.insert("ticketCode".to_string(), Value::String(ticket_code));
                expanded.insert("orderId".to_string(), Value::String(order_id.clone()));
                let label = if existing_label.is_empty() {
                    format!("Vé {}/{}", idx + 1, total_qty)
                } else {
                    existing_label.clone()
                };
                expanded.insert("ticketLabel".to_string(), Value::String(label));
                expanded.insert(
                    "ticketTypeName".to_string(),
                    Value::String(type_name.clone()),
                );
                match &issued_at {
                    Some(ts) => {
                        expanded.insert("issuedAt".to_string(), Value::String(ts.clone()));
                    }
                    None => {
                        expanded.insert("issuedAt".to_string(), Value::Null);
                    }
                }
                expanded.insert("note".to_string(), Value::String(note.clone()));
                result.push(Value::Object(expanded));
            }
            continue;
        }

        result.push(Value::Object(obj));
    }
    result
}

fn is_single_ticket_or_order(obj: &Map<String, Value>) -> bool {
    !first_str(&[obj.get("ticketCode"), obj.get("code")]).is_empty() || has_order_ticket_arrays(obj)
}

fn from_map(map: Map<String, Value>) -> Vec<Value> {
    let mut out = Vec::new();
    for (key, item) in map {
        let Value::Object(mut obj) = item else {
            continue;
        };
        if has_order_ticket_arrays(&obj) {
            let oid = first_str(&[obj.get("orderId"), obj.get("order_id"), obj.get("id")]);
            let final_oid = if oid.is_empty() { key } else { oid };
            obj.insert("orderId".to_string(), Value::String(final_oid));
        } else {
            let tc = first_str(&[obj.get("ticketCode"), obj.get("code")]);
            let final_tc = if tc.is_empty() { key } else { tc };
            obj.insert("ticketCode".to_string(), Value::String(final_tc));
        }
        out.push(Value::Object(obj));
    }
    out
}

/// Lấy danh sách vé từ các cấu trúc JSON phổ biến
pub fn extract_json_tickets(data: Value) -> Vec<Value> {
    match data {
        Value::Array(arr) => expand_order_items(arr),
        Value::Object(mut obj) => {
            if is_single_ticket_or_order(&obj) {
                return expand_order_items(vec![Value::Object(obj)]);
            }
            for key in ["tickets", "orders", "data", "items"] {
                if let Some(v) = obj.get(key) {
                    if v.is_array() || v.is_object() {
                        let taken = obj.remove(key).unwrap();
                        return match taken {
                            Value::Array(arr) => expand_order_items(arr),
                            Value::Object(m) => expand_order_items(from_map(m)),
                            _ => Vec::new(),
                        };
                    }
                }
            }
            expand_order_items(from_map(obj))
        }
        _ => Vec::new(),
    }
}

/// Phát hiện dấu phân cách CSV: Excel tiếng Việt thường lưu bằng dấu chấm phẩy ';'
pub fn detect_delimiter(text: &str) -> char {
    let clean = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let first_line = clean.split(['\r', '\n']).next().unwrap_or("");
    let counts = [
        (',', first_line.matches(',').count()),
        (';', first_line.matches(';').count()),
        ('\t', first_line.matches('\t').count()),
    ];
    let mut best = (',', 0usize);
    for (ch, cnt) in counts {
        if cnt > best.1 {
            best = (ch, cnt);
        }
    }
    if best.1 > 0 {
        best.0
    } else {
        ','
    }
}

/// Phân tích file CSV thuần (RFC 4180)
pub fn parse_csv(text: &str, delimiter: Option<char>) -> Vec<Vec<String>> {
    let delim = delimiter.unwrap_or_else(|| detect_delimiter(text));
    let clean = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let chars: Vec<char> = clean.chars().collect();
    let len = chars.len();

    let mut lines: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut in_quotes = false;
    let mut field = String::new();

    let mut i = 0;
    while i < len {
        let c = chars[i];
        let next = if i + 1 < len {
            Some(chars[i + 1])
        } else {
            None
        };

        if in_quotes {
            if c == '"' {
                if next == Some('"') {
                    field.push('"');
                    i += 1;
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' {
            in_quotes = true;
        } else if c == delim {
            row.push(field.trim().to_string());
            field.clear();
        } else if c == '\r' || c == '\n' {
            row.push(field.trim().to_string());
            field.clear();
            if row.iter().any(|f| !f.is_empty()) {
                lines.push(row);
            }
            row = Vec::new();
            if c == '\r' && next == Some('\n') {
                i += 1;
            }
        } else {
            field.push(c);
        }

        i += 1;
    }

    if !field.is_empty() || !row.is_empty() {
        row.push(field.trim().to_string());
        if row.iter().any(|f| !f.is_empty()) {
            lines.push(row);
        }
    }

    lines
}

/// Xử lý import dữ liệu vé từ nội dung chuỗi (hỗ trợ cả JSON và CSV)
pub fn import_tickets_data(
    db: &Db,
    raw_content: &str,
    filename: &str,
) -> Result<ImportResult, String> {
    if raw_content.trim().is_empty() {
        return Err("Dữ liệu rỗng".to_string());
    }

    let filename_trimmed = filename.trim();
    let filename_lower = filename_trimmed.to_lowercase();
    let trimmed = raw_content
        .strip_prefix('\u{FEFF}')
        .unwrap_or(raw_content)
        .trim();
    let is_csv = filename_lower.ends_with(".csv")
        || (!filename_lower.ends_with(".json")
            && !trimmed.starts_with('{')
            && !trimmed.starts_with('['));

    let mut tickets_list: Vec<Value> = Vec::new();

    if is_csv {
        let csv_rows = parse_csv(raw_content, None);
        if csv_rows.len() < 2 {
            return Err("File CSV không có dữ liệu hoặc thiếu dòng tiêu đề".to_string());
        }

        let headers: Vec<String> = csv_rows[0]
            .iter()
            .map(|h| h.trim().to_lowercase())
            .collect();

        let find_index = |names: &[&str]| -> Option<usize> {
            for &n in names {
                let nl = n.to_lowercase();
                if let Some(idx) = headers.iter().position(|h| h == &nl) {
                    return Some(idx);
                }
            }
            for &n in names {
                let nl = n.to_lowercase();
                if let Some(idx) = headers.iter().position(|h| h.contains(&nl)) {
                    return Some(idx);
                }
            }
            None
        };

        let code_idx = find_index(&["mã vé", "ticketcode", "ticket_code", "code", "mã"])
            .ok_or_else(|| "File CSV thiếu cột Mã vé (ticketCode)".to_string())?;
        let name_idx = find_index(&["họ tên", "tên khách hàng", "customername", "tên", "name"]);
        let phone_idx = find_index(&["số điện thoại", "sđt", "phone", "điện thoại"]);
        let email_idx = find_index(&["email", "thư điện tử"]);
        let order_id_idx = find_index(&["mã đơn hàng", "orderid", "order_id", "đơn hàng"]);
        let label_idx = find_index(&[
            "số thứ tự vé",
            "số lượng vé",
            "ticketlabel",
            "label",
            "vé số",
        ]);
        let type_idx = find_index(&["loại vé", "tickettypename", "type"]);
        let status_idx = find_index(&["trạng thái", "status"]);
        let checked_in_idx = find_index(&["đã check-in", "đã soát", "checkedin", "checked_in"]);
        let checked_at_idx = find_index(&[
            "thời gian check-in",
            "thời điểm check in",
            "checkedinat",
            "checked_at",
        ]);
        let gate_idx = find_index(&["cổng soát vé", "cổng vào", "cổng", "gate"]);
        let issued_at_idx = find_index(&[
            "thời điểm mua vé",
            "thời gian mua vé",
            "issuedat",
            "purchasetime",
            "ngày mua",
        ]);
        let note_idx = find_index(&["ghi chú", "note", "voucher"]);

        let cell = |row: &[String], idx: Option<usize>| -> String {
            idx.and_then(|i| row.get(i))
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        };

        for row in csv_rows.iter().skip(1) {
            let code = cell(row, Some(code_idx)).to_uppercase();
            if code.is_empty() {
                continue;
            }
            let is_checked = checked_in_idx
                .map(|i| to_bool(&Value::String(cell(row, Some(i)))))
                .unwrap_or(false);

            let mut m = Map::new();
            m.insert("ticketCode".to_string(), Value::String(code));
            m.insert(
                "customerName".to_string(),
                Value::String(cell(row, name_idx)),
            );
            m.insert("phone".to_string(), Value::String(cell(row, phone_idx)));
            m.insert("email".to_string(), Value::String(cell(row, email_idx)));
            m.insert(
                "orderId".to_string(),
                Value::String(cell(row, order_id_idx)),
            );
            let label = cell(row, label_idx);
            m.insert(
                "ticketLabel".to_string(),
                Value::String(if label.is_empty() && label_idx.is_none() {
                    "Vé 1/1".to_string()
                } else {
                    label
                }),
            );
            let ttype = cell(row, type_idx);
            m.insert(
                "ticketTypeName".to_string(),
                Value::String(if ttype.is_empty() && type_idx.is_none() {
                    "Vé Sự Kiện".to_string()
                } else {
                    ttype
                }),
            );
            let status = cell(row, status_idx);
            m.insert(
                "status".to_string(),
                Value::String(if status.is_empty() && status_idx.is_none() {
                    "VALID".to_string()
                } else {
                    status
                }),
            );
            m.insert("checkedIn".to_string(), Value::Bool(is_checked));
            let checked_at = if is_checked {
                let v = cell(row, checked_at_idx);
                if v.is_empty() {
                    Value::Null
                } else {
                    Value::String(v)
                }
            } else {
                Value::Null
            };
            m.insert("checkedInAt".to_string(), checked_at);
            let gate = if is_checked {
                let v = cell(row, gate_idx);
                if v.is_empty() {
                    Value::Null
                } else {
                    Value::String(v)
                }
            } else {
                Value::Null
            };
            m.insert("gate".to_string(), gate);
            let issued = cell(row, issued_at_idx);
            m.insert(
                "issuedAt".to_string(),
                if issued.is_empty() {
                    Value::Null
                } else {
                    Value::String(issued)
                },
            );
            m.insert("note".to_string(), Value::String(cell(row, note_idx)));
            tickets_list.push(Value::Object(m));
        }
    } else {
        let data: Value = serde_json::from_str(trimmed)
            .map_err(|e| format!("Định dạng JSON không hợp lệ: {}", e))?;
        tickets_list = extract_json_tickets(data);
    }

    tickets_list.retain(|item| item.is_object());

    if tickets_list.is_empty() {
        return Err("Không tìm thấy vé nào hợp lệ trong dữ liệu".to_string());
    }

    let mut count_total: usize = 0;
    let mut count_checked_in: usize = 0;
    let mut count_not_valid: usize = 0;

    let mut conn = db.lock();
    let tx = conn
        .transaction()
        .map_err(|e| format!("Lỗi bắt đầu transaction import: {}", e))?;

    {
        let mut upsert_stmt = tx
            .prepare(
                r#"
                INSERT INTO tickets (
                  code, name, phone, email, order_id, label, type, status, checked_in, checked_at, gate, issued_at, note, raw_json
                ) VALUES (
                  ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14
                )
                ON CONFLICT(code) DO UPDATE SET
                  name = excluded.name,
                  phone = excluded.phone,
                  email = excluded.email,
                  order_id = excluded.order_id,
                  label = excluded.label,
                  type = excluded.type,
                  status = excluded.status,
                  checked_in = CASE WHEN tickets.checked_in = 1 THEN 1 ELSE excluded.checked_in END,
                  checked_at = CASE WHEN tickets.checked_in = 1 THEN tickets.checked_at ELSE excluded.checked_at END,
                  gate = CASE WHEN tickets.checked_in = 1 THEN tickets.gate ELSE excluded.gate END,
                  issued_at = COALESCE(excluded.issued_at, tickets.issued_at),
                  note = CASE WHEN excluded.note IS NOT NULL AND excluded.note != '' THEN excluded.note ELSE tickets.note END,
                  raw_json = excluded.raw_json
                "#,
            )
            .map_err(|e| format!("Lỗi chuẩn bị câu lệnh upsert: {}", e))?;

        for item in &tickets_list {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let code = first_str(&[obj.get("ticketCode"), obj.get("code")]).to_uppercase();
            if code.is_empty() || code.contains('*') {
                continue;
            }

            let raw_status = normalize_status(obj.get("status").unwrap_or(&Value::Null));
            let checked_val = obj
                .get("checkedIn")
                .or_else(|| obj.get("checked_in"))
                .unwrap_or(&Value::Null);
            let checked_in: i64 = if to_bool(checked_val) { 1 } else { 0 };
            let checked_at: Option<String> = if checked_in == 1 {
                let s = first_str(&[obj.get("checkedInAt"), obj.get("checked_at")]);
                if s.is_empty() {
                    None
                } else {
                    Some(s)
                }
            } else {
                None
            };
            let gate: Option<String> = if checked_in == 1 {
                let s = first_str(&[obj.get("gate")]);
                Some(if s.is_empty() {
                    "PRE_CHECKIN".to_string()
                } else {
                    s
                })
            } else {
                None
            };
            let issued_raw = first_str(&[obj.get("issuedAt"), obj.get("issued_at")]);
            let issued_at: Option<String> = if !issued_raw.is_empty() {
                Some(issued_raw)
            } else {
                format_order_timestamp(obj)
            };
            let note = first_str(&[obj.get("note"), obj.get("notes"), obj.get("ghiChu")]);

            let name = first_str(&[obj.get("customerName"), obj.get("name")]);
            let phone = normalize_phone(obj.get("phone").unwrap_or(&Value::Null));
            let email = first_str(&[obj.get("email")]);
            let order_id = first_str(&[obj.get("orderId"), obj.get("order_id"), obj.get("id")]);
            let label_raw = first_str(&[obj.get("ticketLabel"), obj.get("label")]);
            let label = if label_raw.is_empty() {
                "Vé 1/1".to_string()
            } else {
                label_raw
            };
            let type_raw = first_str(&[
                obj.get("ticketTypeName"),
                obj.get("type"),
                obj.get("ticketType"),
            ]);
            let ticket_type = if type_raw.is_empty() {
                "Vé Sự Kiện".to_string()
            } else {
                type_raw
            };
            let raw_json = serde_json::to_string(item).unwrap_or_else(|_| "{}".to_string());

            if checked_in == 1 {
                count_checked_in += 1;
            }
            if raw_status != "VALID" {
                count_not_valid += 1;
            }

            upsert_stmt
                .execute(params![
                    code,
                    name,
                    phone,
                    email,
                    order_id,
                    label,
                    ticket_type,
                    raw_status,
                    checked_in,
                    checked_at,
                    gate,
                    issued_at,
                    note,
                    raw_json
                ])
                .map_err(|e| format!("Lỗi lưu vé {}: {}", code, e))?;
            count_total += 1;
        }
    }

    tx.commit()
        .map_err(|e| format!("Lỗi commit transaction import: {}", e))?;

    let stats = conn
        .query_row(
            r#"
            SELECT
              COUNT(*) AS total,
              COALESCE(SUM(CASE WHEN checked_in = 1 THEN 1 ELSE 0 END), 0) AS checked,
              COALESCE(SUM(CASE WHEN status != 'VALID' THEN 1 ELSE 0 END), 0) AS not_valid,
              COALESCE(SUM(CASE WHEN status = 'VALID' AND checked_in = 0 THEN 1 ELSE 0 END), 0) AS remaining
            FROM tickets
            "#,
            [],
            |row| {
                Ok(DbStats {
                    total: row.get(0)?,
                    checked: row.get(1)?,
                    not_valid: row.get(2)?,
                    remaining: row.get(3)?,
                })
            },
        )
        .map_err(|e| format!("Lỗi truy vấn thống kê sau import: {}", e))?;

    Ok(ImportResult {
        success: true,
        count_total,
        count_checked_in,
        count_not_valid,
        db_stats: stats,
        message: "Nhập thành công".to_string(),
    })
}

/// CLI entrypoint cho lệnh `soatve import <file>`
pub fn run_import_cli(db_path: &Path, file_path: &Path) -> Result<ImportResult, String> {
    println!("\n========================================");
    println!("[*] Bắt đầu nhập vé từ: {}", file_path.display());

    if !file_path.exists() {
        return Err(format!("Không tìm thấy file: {}", file_path.display()));
    }

    let raw_content = fs::read_to_string(file_path).map_err(|e| format!("LỖI đọc file: {}", e))?;
    let db = Db::open(db_path)?;
    let filename = file_path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let result = import_tickets_data(&db, &raw_content, filename)?;

    println!("[+] {}!", result.message);
    println!("----------------------------------------");
    println!("- File đã đọc:               {} vé", result.count_total);
    println!(
        "- Số vé đã check-in sẵn:     {} vé",
        result.count_checked_in
    );
    println!("- Số vé status khác VALID:   {} vé", result.count_not_valid);
    println!("----------------------------------------");
    println!("[*] Hiện có trong Database:");
    println!("  + Tổng số vé trong DB:     {} vé", result.db_stats.total);
    println!(
        "  + Đã check-in:             {} vé",
        result.db_stats.checked
    );
    println!(
        "  + Còn lại (VALID, chưa vào): {} vé",
        result.db_stats.remaining
    );
    println!(
        "  + Vé không hợp lệ (hủy):   {} vé",
        result.db_stats.not_valid
    );
    println!("========================================\n");

    Ok(result)
}
