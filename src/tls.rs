//! tls.rs - Phát hiện IP LAN, tự sinh/kiểm tra chứng chỉ SSL (pure Rust), tải cấu hình rustls,
//! và dò server soát vé đang chạy để chống mở trùng.

use chrono::Datelike;
use rcgen::{
    date_time_ymd, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, KeyPair,
    KeyUsagePurpose, SanType,
};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme};
use std::collections::HashSet;
use std::fs;
use std::io::BufReader;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use x509_parser::prelude::{FromDer, GeneralName, X509Certificate};

/// Lấy danh sách IPv4 LAN cục bộ (bỏ loopback và APIPA 169.254.x.x)
pub fn get_lan_ips() -> Vec<String> {
    let mut ips = Vec::new();
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return ips;
    };
    for iface in ifaces {
        if iface.is_loopback() {
            continue;
        }
        if let IpAddr::V4(v4) = iface.ip() {
            let octets = v4.octets();
            if !(octets[0] == 169 && octets[1] == 254) {
                let s = v4.to_string();
                if !ips.contains(&s) {
                    ips.push(s);
                }
            }
        }
    }
    ips
}

/// Lấy IP LAN chính xác nhất của máy chủ
pub fn get_primary_ip() -> String {
    let ips = get_lan_ips();
    if let Some(ip) = ips
        .iter()
        .find(|ip| ip.starts_with("192.168.") && !ip.starts_with("192.168.56."))
    {
        return ip.clone();
    }
    if let Some(ip) = ips
        .iter()
        .find(|ip| ip.starts_with("192.168.") || ip.starts_with("10.") || ip.starts_with("172."))
    {
        return ip.clone();
    }
    ips.into_iter()
        .next()
        .unwrap_or_else(|| "127.0.0.1".to_string())
}

pub fn get_hostname() -> String {
    hostname::get()
        .ok()
        .and_then(|s| s.into_string().ok())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "localhost".to_string())
}

fn check_existing_cert(cert_path: &Path, key_path: &Path, primary_ip: &str) -> Result<(), String> {
    if !cert_path.exists() || !key_path.exists() {
        return Err("chưa có chứng chỉ".to_string());
    }

    // Kiểm tra đọc được private key
    let key_file =
        fs::File::open(key_path).map_err(|e| format!("không đọc được key.pem ({})", e))?;
    let mut key_reader = BufReader::new(key_file);
    let key = rustls_pemfile::private_key(&mut key_reader)
        .map_err(|e| format!("key.pem không hợp lệ ({})", e))?
        .ok_or_else(|| "key.pem không chứa khóa riêng".to_string())?;

    // Kiểm tra cert.pem
    let cert_file =
        fs::File::open(cert_path).map_err(|e| format!("không đọc được cert.pem ({})", e))?;
    let mut cert_reader = BufReader::new(cert_file);
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut cert_reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("cert.pem không hợp lệ ({})", e))?;
    let first_cert = certs.first().ok_or_else(|| "cert.pem rỗng".to_string())?;

    let (_, parsed) = X509Certificate::from_der(first_cert.as_ref())
        .map_err(|e| format!("không phân tích được X.509 ({})", e))?;

    // Kiểm tra hạn sử dụng (cả chưa tới hạn và đã hết hạn)
    let now_ts = chrono::Utc::now().timestamp();
    if parsed.validity().not_before.timestamp() > now_ts {
        return Err("chứng chỉ cũ chưa có hiệu lực (lệch đồng hồ hệ thống)".to_string());
    }
    if parsed.validity().not_after.timestamp() <= now_ts {
        return Err("chứng chỉ cũ đã hết hạn".to_string());
    }

    // Kiểm tra cert.pem và key.pem có khớp nhau không (tự phục hồi nếu file bị hỏng/lệch)
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("lỗi phiên bản TLS ({})", e))?
        .with_no_client_auth()
        .with_single_cert(certs.clone(), key)
        .map_err(|e| format!("cert.pem và key.pem không khớp ({})", e))?;

    if primary_ip == "127.0.0.1" {
        return Ok(());
    }

    let target_ip: IpAddr = primary_ip
        .parse()
        .map_err(|_| format!("IP không hợp lệ: {}", primary_ip))?;

    let mut san_ips = Vec::new();
    let mut has_ip = false;
    if let Ok(Some(san_ext)) = parsed.subject_alternative_name() {
        for gn in &san_ext.value.general_names {
            if let GeneralName::IPAddress(bytes) = gn {
                let ip_opt = match bytes.len() {
                    4 => Some(IpAddr::V4(Ipv4Addr::new(
                        bytes[0], bytes[1], bytes[2], bytes[3],
                    ))),
                    16 => {
                        let arr: [u8; 16] = (*bytes).try_into().unwrap();
                        Some(IpAddr::V6(std::net::Ipv6Addr::from(arr)))
                    }
                    _ => None,
                };
                if let Some(ip) = ip_opt {
                    if ip == target_ip {
                        has_ip = true;
                    }
                    san_ips.push(ip.to_string());
                }
            }
        }
    }

    if !has_ip {
        let old_info = if san_ips.is_empty() {
            "không rõ".to_string()
        } else {
            san_ips.join(", ")
        };
        return Err(format!(
            "IP máy chủ đã đổi (chứng chỉ cũ cấp cho: {})",
            old_info
        ));
    }

    Ok(())
}

/// Sinh chứng chỉ SSL tự ký pure-Rust (không cần OpenSSL cài sẵn)
pub fn generate_self_signed_cert(
    primary_ip: &str,
    all_ips: &[String],
) -> Result<(String, String), String> {
    let mut params = CertificateParams::default();

    let mut dn = DistinguishedName::new();
    dn.push(DnType::CountryName, "VN");
    dn.push(DnType::StateOrProvinceName, "Hanoi");
    dn.push(DnType::LocalityName, "Hanoi");
    dn.push(DnType::OrganizationName, "Hung Vuong Concert");
    dn.push(DnType::OrganizationalUnitName, "Soat Ve LAN");
    dn.push(DnType::CommonName, primary_ip);
    params.distinguished_name = dn;

    params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyEncipherment,
    ];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];

    // Dùng thời gian thực tế: lùi 1 ngày tránh lệch đồng hồ điện thoại, hạn 365 ngày
    let utc_now = chrono::Utc::now();
    let not_before = utc_now - chrono::Duration::days(1);
    let not_after = utc_now + chrono::Duration::days(365);
    params.not_before = date_time_ymd(
        not_before.year(),
        not_before.month() as u8,
        not_before.day() as u8,
    );
    params.not_after = date_time_ymd(
        not_after.year(),
        not_after.month() as u8,
        not_after.day() as u8,
    );

    let mut seen_ips = HashSet::new();
    let mut candidate_ips = vec![
        primary_ip.to_string(),
        "192.168.1.10".to_string(),
        "192.168.137.1".to_string(),
        "127.0.0.1".to_string(),
    ];
    candidate_ips.extend(all_ips.iter().cloned());

    for ip_str in candidate_ips {
        if let Ok(ip) = ip_str.parse::<IpAddr>() {
            if seen_ips.insert(ip) {
                params.subject_alt_names.push(SanType::IpAddress(ip));
            }
        }
    }

    let host_lower = get_hostname().to_lowercase();
    let mut seen_dns = HashSet::new();
    for dns in [
        "localhost".to_string(),
        "soatve.local".to_string(),
        format!("{}.local", host_lower),
        host_lower,
    ] {
        if !dns.is_empty() && seen_dns.insert(dns.clone()) {
            if let Ok(ia5) = dns.try_into() {
                params.subject_alt_names.push(SanType::DnsName(ia5));
            }
        }
    }

    let key_pair = KeyPair::generate().map_err(|e| format!("Lỗi tạo khóa SSL: {}", e))?;
    let cert = params
        .self_signed(&key_pair)
        .map_err(|e| format!("Lỗi tự ký chứng chỉ SSL: {}", e))?;

    Ok((cert.pem(), key_pair.serialize_pem()))
}

/// Kiểm tra và tự động sinh chứng chỉ SSL phù hợp với IP LAN hiện tại
pub fn ensure_ssl_cert(
    certs_dir: &Path,
    primary_ip: &str,
    all_ips: &[String],
) -> Result<(), String> {
    let cert_path = certs_dir.join("cert.pem");
    let key_path = certs_dir.join("key.pem");

    if let Err(reason) = check_existing_cert(&cert_path, &key_path, primary_ip) {
        fs::create_dir_all(certs_dir)
            .map_err(|e| format!("Không tạo được thư mục certs: {}", e))?;
        let (cert_pem, key_pem) = generate_self_signed_cert(primary_ip, all_ips)?;
        fs::write(&key_path, key_pem).map_err(|e| format!("Không ghi được key.pem: {}", e))?;
        fs::write(&cert_path, cert_pem).map_err(|e| format!("Không ghi được cert.pem: {}", e))?;

        println!(
            "\n[!] ĐÃ TẠO CHỨNG CHỈ SSL MỚI (Rust) cho IP {} - Lý do: {}",
            primary_ip, reason
        );
        println!("[!] Điện thoại nhân viên đã kết nối trước đó cần QUÉT LẠI mã QR bên dưới");
        println!("    và chấp nhận cảnh báo chứng chỉ một lần nữa.\n");
    }

    Ok(())
}

/// Nạp chứng chỉ SSL vào rustls ServerConfig
pub fn load_tls_config(certs_dir: &Path) -> Result<Arc<ServerConfig>, String> {
    let cert_path = certs_dir.join("cert.pem");
    let key_path = certs_dir.join("key.pem");

    let cert_file = fs::File::open(&cert_path)
        .map_err(|e| format!("Không đọc được {}: {}", cert_path.display(), e))?;
    let mut cert_reader = BufReader::new(cert_file);
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut cert_reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("Lỗi đọc cert.pem: {}", e))?;
    if certs.is_empty() {
        return Err("File cert.pem không có chứng chỉ nào".to_string());
    }

    let key_file = fs::File::open(&key_path)
        .map_err(|e| format!("Không đọc được {}: {}", key_path.display(), e))?;
    let mut key_reader = BufReader::new(key_file);
    let key: PrivateKeyDer<'static> = rustls_pemfile::private_key(&mut key_reader)
        .map_err(|e| format!("Lỗi đọc key.pem: {}", e))?
        .ok_or_else(|| "File key.pem không có khóa riêng hợp lệ".to_string())?;

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut cfg = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("Lỗi phiên bản TLS: {}", e))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("Lỗi cấu hình TLS: {}", e))?;
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(Arc::new(cfg))
}

/// Bộ xác thực bỏ qua chứng chỉ tự ký CHỈ dùng để dò localhost `/api/health`
#[derive(Debug)]
struct LocalhostInsecureVerifier;

impl ServerCertVerifier for LocalhostInsecureVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PKCS1_SHA256,
            SignatureScheme::RSA_PKCS1_SHA384,
            SignatureScheme::RSA_PKCS1_SHA512,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::ECDSA_NISTP521_SHA512,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::ED25519,
        ]
    }
}

fn decode_chunked_body(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some((size_line, after_size)) = rest.split_once("\r\n") {
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let Ok(chunk_len) = usize::from_str_radix(hex_part, 16) else {
            return raw.to_string();
        };
        if chunk_len == 0 {
            break;
        }
        if after_size.len() < chunk_len {
            out.push_str(after_size);
            break;
        }
        out.push_str(&after_size[..chunk_len]);
        rest = after_size[chunk_len..]
            .strip_prefix("\r\n")
            .unwrap_or(&after_size[chunk_len..]);
    }
    out
}

async fn probe_single_port(port: u16, app_id: &str) -> Option<u16> {
    if port == 0 {
        return None;
    }
    let fut = async {
        let tcp = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let client_cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .ok()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(LocalhostInsecureVerifier))
            .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(client_cfg));
        let server_name = ServerName::try_from("localhost").ok()?;
        let mut tls = connector.connect(server_name, tcp).await.ok()?;

        let req = format!(
            "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            port
        );
        tls.write_all(req.as_bytes()).await.ok()?;
        tls.flush().await.ok()?;

        let mut buf = Vec::with_capacity(1024);
        let mut limited = tls.take(16 * 1024);
        let _ = limited.read_to_end(&mut buf).await;
        let text = String::from_utf8_lossy(&buf);
        let (headers_part, raw_body) = text.split_once("\r\n\r\n")?;
        let is_chunked = headers_part
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked");
        let body_str = if is_chunked {
            decode_chunked_body(raw_body)
        } else {
            raw_body.to_string()
        };
        let json: serde_json::Value = serde_json::from_str(body_str.trim()).ok()?;
        if json.get("app").and_then(|v| v.as_str()) == Some(app_id) {
            Some(port)
        } else {
            None
        }
    };

    tokio::time::timeout(Duration::from_millis(800), fut)
        .await
        .ok()
        .flatten()
}

/// Dò xem đã có server soát vé chạy trên các cổng ứng viên chưa (chống mở 2 cửa sổ)
pub async fn probe_running_server(ports: &[u16], app_id: &str) -> Option<u16> {
    let mut handles = Vec::new();
    for &p in ports {
        if p == 0 {
            continue;
        }
        let id = app_id.to_string();
        handles.push(tokio::spawn(async move { probe_single_port(p, &id).await }));
    }
    for h in handles {
        if let Ok(Some(port)) = h.await {
            return Some(port);
        }
    }
    None
}
