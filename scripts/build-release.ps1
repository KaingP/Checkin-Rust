<#
.SYNOPSIS
  Tạo GÓI PHÁT HÀNH Rust chạy 1 cú nhấp cho Windows (chỉ 1 file .exe duy nhất, không cần Node.js/Internet).

.EXAMPLE
  pwsh -File scripts/build-release.ps1
  pwsh -File scripts/build-release.ps1 -SkipBuild
#>

param(
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent $PSScriptRoot
$Name = "SoatVe-GameOn-Windows-x64"
$ReleaseDir = Join-Path $Root "release"
$Out = Join-Path $ReleaseDir $Name
$Zip = Join-Path $ReleaseDir "$Name.zip"

# Biên dịch bản release mới nhất (trừ khi truyền -SkipBuild)
$BinPath = Join-Path $Root "target\release\soatve.exe"
if (-not $SkipBuild -or -not (Test-Path $BinPath)) {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        $CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
        if (Test-Path (Join-Path $CargoBin "cargo.exe")) {
            $env:PATH = "$CargoBin;$env:PATH"
        }
    }
    # Ưu tiên MinGW-w64 64-bit nếu có trên PATH (tránh xung đột khi MinGW 32-bit cũ đứng trước)
    $Mingw64Gcc = Get-Command x86_64-w64-mingw32-gcc.exe -ErrorAction SilentlyContinue
    if ($Mingw64Gcc) {
        $Mingw64Dir = Split-Path -Parent $Mingw64Gcc.Source
        $env:PATH = "$Mingw64Dir;$env:PATH"
    }
    Write-Host "[*] Đang biên dịch bản release mới nhất (cargo build --release)..."
    Push-Location $Root
    try {
        cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release thất bại" }
    } finally {
        Pop-Location
    }
}
if (-not (Test-Path $BinPath)) {
    throw "Không tìm thấy binary sau khi biên dịch: $BinPath"
}

# Đọc phiên bản từ Cargo.toml
$CargoToml = Get-Content (Join-Path $Root "Cargo.toml") -Raw
$Version = if ($CargoToml -match 'version\s*=\s*"([^"]+)"') { $Matches[1] } else { "2.0.0" }

Write-Host "`n[*] Tạo gói phát hành $Name (Rust v$Version)"

if (Test-Path $Out) { Remove-Item $Out -Recurse -Force }
if (Test-Path $Zip) { Remove-Item $Zip -Force }
New-Item -ItemType Directory -Path $Out -Force | Out-Null
New-Item -ItemType Directory -Path (Join-Path $Out "data") -Force | Out-Null
New-Item -ItemType Directory -Path (Join-Path $Out "scripts") -Force | Out-Null

# 1. Sao chép binary (đã nhúng sẵn giao diện web public/) + script hỗ trợ tường lửa
Copy-Item $BinPath (Join-Path $Out "soatve.exe")
Copy-Item (Join-Path $Root "start.bat") (Join-Path $Out "start.bat")
Copy-Item (Join-Path $Root "scripts\open-firewall.bat") (Join-Path $Out "scripts\open-firewall.bat")
if (Test-Path (Join-Path $Root "README.md")) { Copy-Item (Join-Path $Root "README.md") (Join-Path $Out "README.md") }
if (Test-Path (Join-Path $Root "CHANGELOG.md")) { Copy-Item (Join-Path $Root "CHANGELOG.md") (Join-Path $Out "CHANGELOG.md") }

# 2. Hướng dẫn chạy nhanh
$Guide = @(
    "HỆ THỐNG SOÁT VÉ OFFLINE - HÙNG VƯƠNG CONCERT: GAME ON"
    "Phiên bản $Version (Rust Native Binary) - gói chạy sẵn cho Windows (x64), không cần cài đặt thêm bất kỳ phần mềm nào."
    ""
    "CÁCH CHẠY (không cần cài đặt, không cần Internet):"
    "  1. Giải nén toàn bộ file .zip ra một thư mục (ví dụ Desktop). KHÔNG chạy bên trong file .zip."
    '  2. Nhấp đúp vào file "start.bat" (hoặc chạy trực tiếp soatve.exe).'
    '  3. Nếu Windows hỏi quyền mở tường lửa -> bấm "Yes" (để điện thoại kết nối được).'
    '     Nếu Windows SmartScreen chặn -> bấm "More info" -> "Run anyway".'
    '  4. Trình duyệt tự mở trang quản lý. Bấm "Nhập file" để nhập file vé (.json / .csv).'
    "  5. Điện thoại nhân viên vào cùng mạng Wi-Fi, quét mã QR trên cửa sổ đen (hoặc trang /qr)."
    ""
    "TẮT HỆ THỐNG: đóng cửa sổ đen (hoặc bấm Ctrl + C trong cửa sổ đó)."
    "DỮ LIỆU VÉ: lưu trong thư mục data/ (tự sao lưu 5 phút/lần vào data/backup/)."
    "CHUYỂN SANG MÁY KHÁC: sao chép cả thư mục data/ sang gói trên máy mới (qua USB, không gửi lên mạng)."
    ""
) -join "`r`n"
[System.IO.File]::WriteAllText((Join-Path $Out "HUONG-DAN-CHAY.txt"), $Guide, (New-Object System.Text.UTF8Encoding($false)))

# 3. Kiểm tra an toàn: TUYỆT ĐỐI không có dữ liệu vé / chứng chỉ bí mật
$Forbidden = @()
Get-ChildItem $Out -Recurse -File | ForEach-Object {
    if ($_.Name -match '\.(db|db-wal|db-shm|sqlite|csv|xlsx?|pem|key)$' -or $_.Name -match '^(tickets|.*orders).*\.json$') {
        $Forbidden += $_.FullName.Substring($Out.Length + 1)
    }
}
if ((Get-ChildItem (Join-Path $Out "data")).Count -gt 0) { $Forbidden += "data/ (không rỗng)" }
if (Test-Path (Join-Path $Out "certs")) { $Forbidden += "certs/" }
if ($Forbidden.Count -gt 0) {
    Remove-Item $Out -Recurse -Force
    throw "DỪNG: gói có file dữ liệu/bí mật không được phép: $($Forbidden -join ', ')"
}

# 4. Nén .zip bằng tar.exe tích hợp của Windows 10+
Write-Host "[*] Nén file .zip..."
$WinTar = Join-Path ($env:SystemRoot) "System32\tar.exe"
Push-Location $ReleaseDir
try {
    & $WinTar -a -c -f (Split-Path -Leaf $Zip) $Name
    if ($LASTEXITCODE -ne 0) { throw "Nén zip thất bại" }
} finally {
    Pop-Location
}

$DirMb = [math]::Round(((Get-ChildItem $Out -Recurse -File | Measure-Object -Property Length -Sum).Sum / 1MB), 1)
$ZipMb = [math]::Round(((Get-Item $Zip).Length / 1MB), 1)
Write-Host "`n[+] HOÀN TẤT"
Write-Host "    Thư mục:  $Out ($DirMb MB)"
Write-Host "    File zip: $Zip ($ZipMb MB)"
Write-Host "    Gửi file zip này (qua USB / ổ chia sẻ nội bộ) sang máy khác, giải nén và nhấp đúp start.bat.`n"
