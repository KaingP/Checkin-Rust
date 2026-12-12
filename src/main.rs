//! main.rs - Điểm vào chính cho hệ thống soát vé offline (Rust, 1 file thực thi duy nhất)
//! Sự kiện: Hùng Vương Concert: GAME ON
//!
//! Cách dùng:
//!   soatve                      (Khởi chạy server HTTPS/HTTP LAN)
//!   soatve serve                (Khởi chạy server HTTPS/HTTP LAN)
//!   soatve import <file>        (Nhập danh sách vé từ .json hoặc .csv)
//!   soatve export [out_dir]     (Xuất kết quả soát vé ra JSON và CSV)

use soatve::db::{default_data_dir, resolve_base_dir, resolve_db_path};
use soatve::export::run_export_cli;
use soatve::import::run_import_cli;
use soatve::server::run_server;
use std::path::PathBuf;
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn print_help() {
    println!(
        "soatve {} — Hệ thống soát vé offline Hùng Vương Concert: GAME ON\n\n\
         Cách dùng:\n  \
           soatve                      Khởi chạy máy chủ soát vé LAN (HTTPS + HTTP)\n  \
           soatve serve                Khởi chạy máy chủ soát vé LAN\n  \
           soatve import <file>        Nhập danh sách vé từ .json hoặc .csv vào SQLite\n  \
           soatve export [out_dir]     Xuất báo cáo ra tickets_export.json và .csv\n  \
           soatve --version | -V       Hiển thị phiên bản\n  \
           soatve --help    | -h       Hiển thị trợ giúp",
        VERSION
    );
}

#[tokio::main]
async fn main() -> ExitCode {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let base_dir = resolve_base_dir();
    let db_path = resolve_db_path(&base_dir);

    match args.first().map(String::as_str) {
        None | Some("serve") => match run_server().await {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("[!] LỖI server: {}", e);
                ExitCode::FAILURE
            }
        },
        Some("-V") | Some("--version") => {
            println!("soatve {}", VERSION);
            ExitCode::SUCCESS
        }
        Some("-h") | Some("--help") | Some("help") => {
            print_help();
            ExitCode::SUCCESS
        }
        Some("import") => {
            let Some(file) = args.get(1) else {
                eprintln!("[!] Thiếu đường dẫn file vé. Cách dùng: soatve import <file.json|csv>");
                return ExitCode::FAILURE;
            };
            match run_import_cli(&db_path, &PathBuf::from(file)) {
                Ok(_) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("[!] LỖI import: {}", e);
                    ExitCode::FAILURE
                }
            }
        }
        Some("export") => {
            let target = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(|| default_data_dir(&base_dir));
            match run_export_cli(&db_path, &target) {
                Ok(_) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("[!] LỖI export: {}", e);
                    ExitCode::FAILURE
                }
            }
        }
        Some(other) => {
            eprintln!(
                "[!] Lệnh không hợp lệ: '{}'. Chạy `soatve --help` để xem hướng dẫn.",
                other
            );
            ExitCode::FAILURE
        }
    }
}
