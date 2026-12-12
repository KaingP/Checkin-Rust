#!/usr/bin/env bash
# Tạo GÓI PHÁT HÀNH Rust chạy 1 cú nhấp cho macOS / Linux (chỉ 1 binary duy nhất, không cần Node.js/Internet)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OS_NAME="$(uname -s)"
case "$OS_NAME" in
  Darwin) OS_LABEL="macOS" ;;
  Linux)  OS_LABEL="Linux" ;;
  *)      OS_LABEL="$OS_NAME" ;;
esac
ARCH="$(uname -m)"
NAME="SoatVe-GameOn-${OS_LABEL}-${ARCH}"
RELEASE_DIR="$ROOT/release"
OUT="$RELEASE_DIR/$NAME"
ZIP="$RELEASE_DIR/${NAME}.zip"

SKIP_BUILD=0
if [ "${1:-}" = "--skip-build" ]; then
  SKIP_BUILD=1
fi

BIN="$ROOT/target/release/soatve"
if [ "$SKIP_BUILD" -ne 1 ] || [ ! -x "$BIN" ]; then
  export PATH="$HOME/.cargo/bin:$PATH"
  echo "[*] Đang biên dịch bản release mới nhất (cargo build --release)..."
  (cd "$ROOT" && cargo build --release)
fi
if [ ! -x "$BIN" ]; then
  echo "[LỖI] Không tìm thấy binary sau khi biên dịch: $BIN"
  exit 1
fi

VERSION="$(grep -m1 '^version' "$ROOT/Cargo.toml" | sed -E 's/.*"([^"]+)".*/\1/')"
echo ""
echo "[*] Tạo gói phát hành $NAME (Rust v$VERSION)"

rm -rf "$OUT" "$ZIP"
mkdir -p "$OUT/data"

cp "$BIN" "$OUT/soatve"
chmod +x "$OUT/soatve"
cp "$ROOT/start.sh" "$OUT/start.sh"
cp "$ROOT/start.command" "$OUT/start.command"
chmod +x "$OUT/start.sh" "$OUT/start.command"
[ -f "$ROOT/README.md" ] && cp "$ROOT/README.md" "$OUT/README.md"
[ -f "$ROOT/CHANGELOG.md" ] && cp "$ROOT/CHANGELOG.md" "$OUT/CHANGELOG.md"

LAUNCHER="start.sh"
[ "$OS_LABEL" = "macOS" ] && LAUNCHER="start.command"

cat > "$OUT/HUONG-DAN-CHAY.txt" <<EOF
HỆ THỐNG SOÁT VÉ OFFLINE - HÙNG VƯƠNG CONCERT: GAME ON
Phiên bản $VERSION (Rust Native Binary) - gói chạy sẵn cho $OS_LABEL ($ARCH)

CÁCH CHẠY (không cần cài đặt, không cần Internet):
  1. Giải nén toàn bộ file .zip ra một thư mục.
  2. Chạy file "$LAUNCHER" (hoặc ./soatve).
  3. Trình duyệt tự mở trang quản lý. Bấm "Nhập file" để nhập file vé (.json / .csv).
  4. Điện thoại nhân viên vào cùng mạng Wi-Fi, quét mã QR trên terminal (hoặc trang /qr).

TẮT HỆ THỐNG: bấm Ctrl + C hoặc đóng cửa sổ terminal.
DỮ LIỆU VÉ: lưu trong thư mục data/ (tự sao lưu 5 phút/lần vào data/backup/).
EOF

# Kiểm tra an toàn: không chứa file dữ liệu vé hay chứng chỉ
if find "$OUT" -type f \( -iname '*.db' -o -iname '*.db-wal' -o -iname '*.db-shm' -o -iname '*.sqlite' -o -iname '*.csv' -o -iname '*.xls' -o -iname '*.xlsx' -o -iname '*.pem' -o -iname '*.key' -o -iname 'tickets*.json' -o -iname '*orders*.json' \) | grep -q .; then
  rm -rf "$OUT"
  echo "[LỖI] DỪNG: gói có file dữ liệu/bí mật không được phép!"
  exit 1
fi

(cd "$RELEASE_DIR" && zip -qry "$ZIP" "$NAME")
echo "[+] HOÀN TẤT: $ZIP"
