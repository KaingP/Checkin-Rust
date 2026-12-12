@echo off
chcp 65001 >nul 2>nul
setlocal EnableExtensions
pushd "%~dp0"
title HE THONG SOAT VE (RUST) - HUNG VUONG CONCERT: GAME ON

echo =====================================================================
echo  HE THONG SOAT VE OFFLINE (RUST) - HUNG VUONG CONCERT: GAME ON
echo  (Dong cua so nay = tat he thong soat ve)
echo =====================================================================
echo.

:: ---------------------------------------------------------------------
:: 1. Tim file thuc thi Rust (soatve.exe trong goi phat hanh hoac target\release\)
:: ---------------------------------------------------------------------
set "SOATVE_BIN="
if exist "%CD%\soatve.exe" (
    set "SOATVE_BIN=%CD%\soatve.exe"
) else if exist "%CD%\target\release\soatve.exe" (
    set "SOATVE_BIN=%CD%\target\release\soatve.exe"
)

if not defined SOATVE_BIN (
    if exist "%CD%\Cargo.toml" (
        where cargo >nul 2>nul
        if errorlevel 1 (
            if exist "%USERPROFILE%\.cargo\bin\cargo.exe" (
                set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
            )
        )
        where cargo >nul 2>nul
        if errorlevel 1 (
            echo [LOI] Khong tim thay soatve.exe va may chua cai Rust ^(cargo^).
            echo       Hay dung GOI PHAT HANH ^(.zip da kem san soatve.exe^),
            echo       hoac cai Rust tu https://rustup.rs roi chay lai file nay.
            goto :fail
        )
        call :prefer_mingw64
        echo [*] Lan chay dau tien tu ma nguon: dang bien dich ban release ^(Rust^)...
        call cargo build --release
        if errorlevel 1 (
            echo.
            echo [LOI] Bien dich Rust that bai! Vui long xem thong bao loi o tren.
            goto :fail
        )
        set "SOATVE_BIN=%CD%\target\release\soatve.exe"
    ) else (
        echo [LOI] Khong tim thay soatve.exe trong thu muc: %CD%
        echo Hay GIAI NEN toan bo file .zip ra mot thu muc roi chay lai file nay.
        echo ^(Khong chay truc tiep ben trong file .zip^)
        goto :fail
    )
)

:: ---------------------------------------------------------------------
:: 2. Mo tuong lua Windows cho dien thoai trong mang LAN (hoi quyen Admin 1 lan)
:: ---------------------------------------------------------------------
if defined SKIP_FIREWALL goto :start_server
netsh advfirewall firewall show rule name="SoatVe_LAN_443" >nul 2>nul
if errorlevel 1 (
    if exist "%CD%\scripts\open-firewall.bat" (
        echo [*] Dang mo tuong lua cho dien thoai ket noi. Neu Windows hoi quyen, hay bam "Yes".
        powershell -NoProfile -ExecutionPolicy Bypass -Command "try { Start-Process -FilePath '%CD%\scripts\open-firewall.bat' -Verb RunAs -WindowStyle Hidden -Wait } catch { exit 1 }" >nul 2>nul
        netsh advfirewall firewall show rule name="SoatVe_LAN_443" >nul 2>nul
        if errorlevel 1 (
            echo [!] Chua mo duoc tuong lua. Neu Windows hien hop thoai "Allow access", hay bam Cho phep.
        ) else (
            echo [+] Da mo tuong lua cho mang LAN.
        )
        echo.
    )
)

:: ---------------------------------------------------------------------
:start_server
:: 3. Khoi chay Server Rust (tu mo trinh duyet trang quan ly tren may nay)
:: ---------------------------------------------------------------------
if not exist "data\tickets.db" (
    echo [!] Chua co du lieu ve. Tren trang quan ly vua mo, bam "Nhap file" de nhap file ve ^(.json / .csv^).
    echo.
)
echo [*] Dang khoi dong Server soat ve ^(Rust^)...
echo =====================================================================
if not defined OPEN_BROWSER set "OPEN_BROWSER=1"
"%SOATVE_BIN%"
if errorlevel 1 (
    echo.
    echo [!] Server da dung voi loi. Vui long xem thong bao chi tiet o tren.
    goto :fail
)
popd
exit /b 0

:fail
echo.
popd
pause
exit /b 1

:prefer_mingw64
set "MINGW64_DIR="
for /f "delims=" %%G in ('where x86_64-w64-mingw32-gcc.exe 2^>nul') do (
    set "MINGW64_DIR=%%~dpG"
    goto :prefer_mingw64_done
)
:prefer_mingw64_done
if not defined MINGW64_DIR exit /b 0
if "%MINGW64_DIR:~-1%"=="\" set "MINGW64_DIR=%MINGW64_DIR:~0,-1%"
set "PATH=%MINGW64_DIR%;%PATH%"
exit /b 0
