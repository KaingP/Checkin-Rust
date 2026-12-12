use flate2::write::GzEncoder;
use flate2::Compression;
use std::env;
use std::fs;
use std::io::Write;
use std::path::Path;

const ASSETS: &[(&str, &str)] = &[
    ("public/index.html", "index.html.gz"),
    ("public/html5-qrcode.min.js", "html5-qrcode.min.js.gz"),
    ("public/manifest.json", "manifest.json.gz"),
];

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn main() {
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR not set");
    let out_path = Path::new(&out_dir);
    let mut etags_code = String::new();

    for (src_rel, gz_name) in ASSETS {
        println!("cargo:rerun-if-changed={}", src_rel);
        let raw = fs::read(src_rel)
            .unwrap_or_else(|e| panic!("Không đọc được tài nguyên tĩnh {}: {}", src_rel, e));

        let etag = format!("W/\"{:016x}\"", fnv1a_64(&raw));
        let const_name = match *gz_name {
            "index.html.gz" => "ETAG_INDEX_HTML",
            "html5-qrcode.min.js.gz" => "ETAG_HTML5_QRCODE",
            "manifest.json.gz" => "ETAG_MANIFEST_JSON",
            _ => unreachable!(),
        };
        etags_code.push_str(&format!("pub const {}: &str = {:?};\n", const_name, etag));

        let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
        encoder
            .write_all(&raw)
            .unwrap_or_else(|e| panic!("Lỗi nén gzip {}: {}", src_rel, e));
        let compressed = encoder
            .finish()
            .unwrap_or_else(|e| panic!("Lỗi hoàn tất gzip {}: {}", src_rel, e));

        fs::write(out_path.join(gz_name), compressed)
            .unwrap_or_else(|e| panic!("Lỗi ghi {}: {}", gz_name, e));
    }

    fs::write(out_path.join("asset_etags.rs"), etags_code).expect("Lỗi ghi asset_etags.rs");
}
