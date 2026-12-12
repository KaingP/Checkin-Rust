//! db.rs - Kết nối SQLite dùng chung cho server, import, export
//! Sự kiện: Hùng Vương Concert: GAME ON

use chrono::{DateTime, FixedOffset, Local, Utc};
use rusqlite::{backup::Backup, Connection, OpenFlags};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

pub const SCHEMA_SQL: &str = r#"
  CREATE TABLE IF NOT EXISTS tickets (
    code TEXT PRIMARY KEY,
    name TEXT,
    phone TEXT,
    email TEXT,
    order_id TEXT,
    label TEXT,
    type TEXT,
    status TEXT,
    checked_in INTEGER DEFAULT 0,
    checked_at TEXT,
    gate TEXT,
    issued_at TEXT,
    note TEXT,
    raw_json TEXT
  );

  CREATE TABLE IF NOT EXISTS scan_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    code TEXT,
    result TEXT,
    gate TEXT,
    at TEXT
  );

  CREATE INDEX IF NOT EXISTS idx_tickets_order ON tickets(order_id);
  CREATE INDEX IF NOT EXISTS idx_tickets_search ON tickets(name, phone);
  CREATE INDEX IF NOT EXISTS idx_scan_log_code ON scan_log(code);
  CREATE INDEX IF NOT EXISTS idx_scan_log_at ON scan_log(at);
"#;

/// Xác định thư mục gốc ứng dụng (ưu tiên thư mục dự án nếu chạy từ target/{debug,release},
/// ngược lại luôn dùng thư mục chứa chính file thực thi để chạy độc lập 1 file .exe ở mọi nơi).
pub fn resolve_base_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Some(grandparent) = dir.parent().and_then(|p| p.parent()) {
                if grandparent.join("Cargo.toml").is_file() {
                    return grandparent.to_path_buf();
                }
            }
            return dir.to_path_buf();
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn default_data_dir(base_dir: &Path) -> PathBuf {
    base_dir.join("data")
}

pub fn resolve_db_path(base_dir: &Path) -> PathBuf {
    if let Ok(env_path) = std::env::var("DB_PATH") {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_absolute() {
                return p;
            }
            return std::env::current_dir()
                .unwrap_or_else(|_| base_dir.to_path_buf())
                .join(p);
        }
    }
    default_data_dir(base_dir).join("tickets.db")
}

fn add_column_if_missing(conn: &Connection, column: &str, col_type: &str) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(tickets)")?;
    let mut rows = stmt.query([])?;
    let mut exists = false;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column {
            exists = true;
            break;
        }
    }
    if !exists {
        conn.execute_batch(&format!(
            "ALTER TABLE tickets ADD COLUMN {} {};",
            column, col_type
        ))?;
    }
    Ok(())
}

#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
    path: PathBuf,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Không tạo được thư mục DB {:?}: {}", parent, e))?;
            }
        }

        let conn = Connection::open(path)
            .map_err(|e| format!("Không mở được SQLite {:?}: {}", path, e))?;

        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|e| format!("Lỗi đặt WAL mode: {}", e))?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(|e| format!("Lỗi đặt synchronous=NORMAL: {}", e))?;
        let _ = conn.pragma_update(None, "temp_store", "MEMORY");
        let _ = conn.pragma_update(None, "cache_size", -16000i64);
        let _ = conn.pragma_update(None, "mmap_size", 67_108_864i64);
        conn.busy_timeout(Duration::from_millis(5000))
            .map_err(|e| format!("Lỗi đặt busy_timeout: {}", e))?;

        conn.execute_batch(SCHEMA_SQL)
            .map_err(|e| format!("Lỗi khởi tạo schema SQLite: {}", e))?;
        add_column_if_missing(&conn, "issued_at", "TEXT")
            .map_err(|e| format!("Lỗi migrate cột issued_at: {}", e))?;
        add_column_if_missing(&conn, "note", "TEXT")
            .map_err(|e| format!("Lỗi migrate cột note: {}", e))?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            path: path.to_path_buf(),
        })
    }

    pub fn open_readonly(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            return Err(format!("Không tìm thấy cơ sở dữ liệu: {}", path.display()));
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| format!("Không mở được SQLite readonly {:?}: {}", path, e))?;
        conn.busy_timeout(Duration::from_millis(5000))
            .map_err(|e| format!("Lỗi đặt busy_timeout: {}", e))?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            path: path.to_path_buf(),
        })
    }

    pub fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Sao lưu trực tuyến SQLite an toàn (SQLite Online Backup API) ngay cả khi đang chạy WAL.
    /// Mở kết nối nguồn riêng để không khóa mutex check-in trong lúc sao lưu.
    pub fn backup_to(&self, dest_path: &Path) -> Result<(), String> {
        if let Some(parent) = dest_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Không tạo được thư mục backup: {}", e))?;
            }
        }
        let mut dst = Connection::open(dest_path)
            .map_err(|e| format!("Không mở được file backup {:?}: {}", dest_path, e))?;

        if self.path != Path::new(":memory:") && self.path.exists() {
            let src = Connection::open(&self.path).map_err(|e| {
                format!("Không mở được kết nối nguồn backup {:?}: {}", self.path, e)
            })?;
            let _ = src.busy_timeout(Duration::from_millis(5000));
            let backup = Backup::new(&src, &mut dst)
                .map_err(|e| format!("Lỗi khởi tạo SQLite backup: {}", e))?;
            backup
                .run_to_completion(100, Duration::from_millis(5), None)
                .map_err(|e| format!("Lỗi sao lưu SQLite: {}", e))?;
        } else {
            let src = self.lock();
            let backup = Backup::new(&src, &mut dst)
                .map_err(|e| format!("Lỗi khởi tạo SQLite backup: {}", e))?;
            backup
                .run_to_completion(100, Duration::from_millis(5), None)
                .map_err(|e| format!("Lỗi sao lưu SQLite: {}", e))?;
        }
        Ok(())
    }

    /// Tối ưu chỉ mục & checkpoint WAL trước khi đóng DB
    pub fn close_cleanly(&self) {
        let conn = self.lock();
        let _ = conn.execute_batch("PRAGMA optimize; PRAGMA wal_checkpoint(TRUNCATE);");
    }
}

/// Dọn dẹp bản sao lưu cũ trong backup_dir (giữ tối đa max_keep file .db mới nhất)
pub fn cleanup_old_backups(backup_dir: &Path, max_keep: usize) {
    let entries = match fs::read_dir(backup_dir) {
        Ok(rd) => rd,
        Err(_) => return,
    };

    let mut files: Vec<(String, PathBuf, SystemTime)> = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        if name.ends_with(".db-wal") || name.ends_with(".db-shm") {
            let _ = fs::remove_file(&path);
            continue;
        }
        if name.starts_with("tickets_backup_") && name.ends_with(".db") {
            let mtime = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            files.push((name, path, mtime));
        }
    }

    files.sort_by_key(|a| std::cmp::Reverse(a.2));

    if files.len() > max_keep {
        for (name, path, _) in files.into_iter().skip(max_keep) {
            match fs::remove_file(&path) {
                Ok(_) => println!("[BACKUP CLEAN] Đã xóa bản sao lưu cũ: {}", name),
                Err(e) => eprintln!("[BACKUP CLEAN] Không xóa được {}: {}", name, e),
            }
        }
    }
}

/// Chuẩn hóa giờ ISO theo múi giờ Việt Nam (UTC+7): YYYY-MM-DDTHH:MM:SS+07:00
pub fn vietnam_iso_now() -> String {
    let vn = FixedOffset::east_opt(7 * 3600).unwrap();
    Utc::now()
        .with_timezone(&vn)
        .format("%Y-%m-%dT%H:%M:%S+07:00")
        .to_string()
}

pub fn vietnam_iso_from_ms(ms: i64) -> Option<String> {
    let dt = DateTime::<Utc>::from_timestamp_millis(ms)?;
    let vn = FixedOffset::east_opt(7 * 3600).unwrap();
    Some(
        dt.with_timezone(&vn)
            .format("%Y-%m-%dT%H:%M:%S+07:00")
            .to_string(),
    )
}

pub fn backup_timestamp_now() -> String {
    Local::now().format("%Y%m%d_%H%M%S").to_string()
}
