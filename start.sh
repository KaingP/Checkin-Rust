#!/usr/bin/env bash
# Khoi chay he thong soat ve offline (Rust) tren macOS / Linux
# (macOS: nhap dup file "start.command" de chay)
cd "$(dirname "$0")" || exit 1

echo "====================================================================="
echo " HE THONG SOAT VE OFFLINE (RUST) - HUNG VUONG CONCERT: GAME ON"
echo " (Dong cua so nay = tat he thong soat ve)"
echo "====================================================================="
echo ""

SOATVE_BIN=""
if [ -f "./soatve" ]; then
  chmod +x "./soatve" 2>/dev/null || true
  if [ "$(uname -s)" = "Darwin" ]; then
    xattr -d com.apple.quarantine "./soatve" 2>/dev/null || true
  fi
  SOATVE_BIN="./soatve"
elif [ -f "./target/release/soatve" ]; then
  chmod +x "./target/release/soatve" 2>/dev/null || true
  SOATVE_BIN="./target/release/soatve"
elif [ -f "Cargo.toml" ]; then
  export PATH="$HOME/.cargo/bin:$PATH"
  if ! command -v cargo >/dev/null 2>&1; then
    echo "[LOI] Khong tim thay binary soatve va may chua cai Rust (cargo)."
    echo "      Hay tai GOI PHAT HANH macOS (.zip) trong muc Releases tren GitHub,"
    echo "      hoac cai Rust tai https://rustup.rs roi chay lai."
    exit 1
  fi
  echo "[*] Lan chay dau tien tu ma nguon: dang bien dich ban release (Rust)..."
  cargo build --release || exit 1
  SOATVE_BIN="./target/release/soatve"
else
  echo "[LOI] Khong tim thay file thuc thi soatve. Hay giai nen toan bo file .zip roi chay lai."
  exit 1
fi

if [ ! -f "data/tickets.db" ]; then
  echo "[!] Chua co du lieu ve. Tren trang quan ly vua mo, bam \"Nhap file\" de nhap file ve (.json / .csv)."
  echo ""
fi

# Khi khong chay bang root (macOS/Linux), dung cong HTTP 8080 de mo localhost khong canh bao SSL
# (HTTPS se tu dong dung cong 8443 cho dien thoai trong mang LAN)
if [ "$(id -u)" -ne 0 ] && [ -z "${HTTP_PORT:-}" ]; then
  export HTTP_PORT=8080
fi

echo "[*] Dang khoi dong Server soat ve (Rust)..."
export OPEN_BROWSER="${OPEN_BROWSER:-1}"
exec "$SOATVE_BIN"
