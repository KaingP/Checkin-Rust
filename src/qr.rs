//! qr.rs - Sinh mã QR dạng PNG Data URL (cho trang web & /api/system-info) và dạng Terminal ASCII/Unicode

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use qrcode::render::unicode;
use qrcode::{Color, EcLevel, QrCode};

/// Tạo ảnh PNG mã QR và mã hóa thành `data:image/png;base64,...`
pub fn to_png_data_url(text: &str, target_width: u32, quiet_zone: u32) -> Result<String, String> {
    let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M)
        .map_err(|e| format!("Lỗi tạo mã QR: {}", e))?;

    let modules = code.width() as u32;
    let total_modules = modules + quiet_zone * 2;
    let scale = (target_width / total_modules).max(1);
    let img_size = total_modules * scale;

    // 1 byte per pixel (Grayscale: 0 = black, 255 = white)
    let mut pixels = vec![255u8; (img_size * img_size) as usize];

    for y in 0..modules {
        for x in 0..modules {
            if code[(x as usize, y as usize)] == Color::Dark {
                let start_x = (x + quiet_zone) * scale;
                let start_y = (y + quiet_zone) * scale;
                for dy in 0..scale {
                    let row_offset = ((start_y + dy) * img_size + start_x) as usize;
                    for dx in 0..scale {
                        pixels[row_offset + dx as usize] = 0u8;
                    }
                }
            }
        }
    }

    let mut png_bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, img_size, img_size);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("Lỗi ghi header PNG: {}", e))?;
        writer
            .write_image_data(&pixels)
            .map_err(|e| format!("Lỗi ghi dữ liệu PNG: {}", e))?;
    }

    Ok(format!(
        "data:image/png;base64,{}",
        BASE64.encode(png_bytes)
    ))
}

/// Render mã QR nhỏ gọn ra terminal (tương đương qrcode.toString(..., { type: 'terminal', small: true }))
pub fn to_terminal_string(text: &str) -> Result<String, String> {
    let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M)
        .map_err(|e| format!("Lỗi tạo mã QR: {}", e))?;

    let rendered = code
        .render::<unicode::Dense1x2>()
        .dark_color(unicode::Dense1x2::Light)
        .light_color(unicode::Dense1x2::Dark)
        .quiet_zone(true)
        .build();

    Ok(rendered)
}
