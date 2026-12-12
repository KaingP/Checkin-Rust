//! export.rs - Xuất kết quả soát vé ra JSON (cùng định dạng tickets.json) và CSV
//! Sự kiện: Hùng Vương Concert: GAME ON

use crate::db::Db;
use chrono::{SecondsFormat, Utc};
use serde_json::{Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub struct ExportBundle {
    pub json_string: String,
    pub csv_string: String,
    pub total: usize,
}

pub fn escape_csv_field(val: &str) -> String {
    if val.contains(',') || val.contains('"') || val.contains('\n') || val.contains('\r') {
        format!("\"{}\"", val.replace('"', "\"\""))
    } else {
        val.to_string()
    }
}

pub fn export_data(db: &Db) -> Result<ExportBundle, String> {
    let conn = db.lock();
    let mut stmt = conn
        .prepare(
            "SELECT code, name, phone, email, order_id, label, type, status, checked_in, checked_at, gate, issued_at, note, raw_json
             FROM tickets
             ORDER BY order_id ASC, code ASC",
        )
        .map_err(|e| format!("Lỗi chuẩn bị câu lệnh export: {}", e))?;

    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, i64>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, Option<String>>(11)?,
                row.get::<_, Option<String>>(12)?,
                row.get::<_, Option<String>>(13)?,
            ))
        })
        .map_err(|e| format!("Lỗi truy vấn export: {}", e))?;

    let mut tickets_map = Map::new();

    let csv_headers = [
        "Mã vé",
        "Họ tên",
        "Số điện thoại",
        "Email",
        "Mã đơn hàng",
        "Số thứ tự vé",
        "Loại vé",
        "Trạng thái",
        "Đã check-in",
        "Thời gian check-in",
        "Cổng soát vé",
        "Thời điểm mua vé",
        "Ghi chú",
    ];
    let mut csv_lines: Vec<String> = vec![csv_headers.join(",")];
    let mut total: usize = 0;

    for row_res in rows {
        let (
            code,
            name,
            phone,
            email,
            order_id,
            label,
            ticket_type,
            status,
            checked_in,
            checked_at,
            gate,
            issued_at,
            note,
            raw_json,
        ) = row_res.map_err(|e| format!("Lỗi đọc dòng export: {}", e))?;

        let mut merged: Map<String, Value> = match raw_json.as_deref() {
            Some(rj) if !rj.trim().is_empty() => match serde_json::from_str::<Value>(rj) {
                Ok(Value::Object(m)) => m,
                Ok(_) => Map::new(),
                Err(e) => {
                    eprintln!(
                        "[EXPORT] raw_json của vé {} bị lỗi, chỉ xuất dữ liệu trong DB: {}",
                        code, e
                    );
                    Map::new()
                }
            },
            _ => Map::new(),
        };

        let is_checked_in = checked_in == 1;
        let opt_to_val = |o: &Option<String>| -> Value {
            match o {
                Some(s) => Value::String(s.clone()),
                None => Value::Null,
            }
        };

        merged.insert("ticketCode".to_string(), Value::String(code.clone()));
        merged.insert("customerName".to_string(), opt_to_val(&name));
        merged.insert("phone".to_string(), opt_to_val(&phone));
        merged.insert("email".to_string(), opt_to_val(&email));
        merged.insert("orderId".to_string(), opt_to_val(&order_id));
        merged.insert("ticketLabel".to_string(), opt_to_val(&label));
        merged.insert("ticketTypeName".to_string(), opt_to_val(&ticket_type));
        merged.insert("status".to_string(), opt_to_val(&status));
        merged.insert("checkedIn".to_string(), Value::Bool(is_checked_in));
        merged.insert("checkedInAt".to_string(), opt_to_val(&checked_at));
        merged.insert("gate".to_string(), opt_to_val(&gate));
        merged.insert(
            "note".to_string(),
            Value::String(note.clone().unwrap_or_default()),
        );

        tickets_map.insert(code.clone(), Value::Object(merged));

        let csv_row = [
            escape_csv_field(&code),
            escape_csv_field(name.as_deref().unwrap_or("")),
            escape_csv_field(phone.as_deref().unwrap_or("")),
            escape_csv_field(email.as_deref().unwrap_or("")),
            escape_csv_field(order_id.as_deref().unwrap_or("")),
            escape_csv_field(label.as_deref().unwrap_or("")),
            escape_csv_field(ticket_type.as_deref().unwrap_or("")),
            escape_csv_field(status.as_deref().unwrap_or("")),
            escape_csv_field(if is_checked_in {
                "ĐÃ VÀO"
            } else {
                "CHƯA VÀO"
            }),
            escape_csv_field(checked_at.as_deref().unwrap_or("")),
            escape_csv_field(gate.as_deref().unwrap_or("")),
            escape_csv_field(issued_at.as_deref().unwrap_or("")),
            escape_csv_field(note.as_deref().unwrap_or("")),
        ];
        csv_lines.push(csv_row.join(","));
        total += 1;
    }

    let mut export_obj = Map::new();
    export_obj.insert(
        "eventName".to_string(),
        Value::String("Hùng Vương Concert: GAME ON".to_string()),
    );
    export_obj.insert(
        "exportedAt".to_string(),
        Value::String(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
    );
    export_obj.insert("totalTickets".to_string(), Value::from(total as u64));
    export_obj.insert("tickets".to_string(), Value::Object(tickets_map));

    let json_string = serde_json::to_string_pretty(&Value::Object(export_obj))
        .map_err(|e| format!("Lỗi serialize JSON export: {}", e))?;
    // Thêm UTF-8 BOM (\uFEFF) cho CSV để Excel tiếng Việt hiển thị hoàn hảo
    let csv_string = format!("\u{FEFF}{}", csv_lines.join("\r\n"));

    Ok(ExportBundle {
        json_string,
        csv_string,
        total,
    })
}

/// CLI entrypoint cho lệnh `soatve export [out_dir]`
pub fn run_export_cli(db_path: &Path, out_dir: &Path) -> Result<(PathBuf, PathBuf, usize), String> {
    fs::create_dir_all(out_dir)
        .map_err(|e| format!("Không tạo được thư mục xuất {:?}: {}", out_dir, e))?;

    println!("\n========================================");
    println!("[*] Bắt đầu xuất dữ liệu vé...");

    let db = Db::open_readonly(db_path)?;
    let bundle = export_data(&db)?;

    let json_path = out_dir.join("tickets_export.json");
    let csv_path = out_dir.join("tickets_export.csv");

    fs::write(&json_path, &bundle.json_string).map_err(|e| format!("Lỗi ghi file JSON: {}", e))?;
    fs::write(&csv_path, &bundle.csv_string).map_err(|e| format!("Lỗi ghi file CSV: {}", e))?;

    println!("[+] Đã xuất {} vé ra 2 định dạng:", bundle.total);
    println!("  - JSON: {}", json_path.display());
    println!("  - CSV:  {}", csv_path.display());
    println!("========================================\n");

    Ok((json_path, csv_path, bundle.total))
}
