@echo off
:: Mo tuong lua Windows cho he thong soat ve (chay voi quyen Administrator, start.bat tu goi)
for %%P in (443 80 8443 9443 3443) do (
    netsh advfirewall firewall show rule name="SoatVe_LAN_%%P" >nul 2>nul || netsh advfirewall firewall add rule name="SoatVe_LAN_%%P" dir=in action=allow protocol=TCP localport=%%P profile=any >nul 2>nul
)
exit /b 0
