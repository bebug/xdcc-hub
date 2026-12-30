@echo off
title XDCC Hub
cd /d "%~dp0"
rem the address comes from "bind" in config.json (without it the program uses 127.0.0.1:8080)
set "URL=http://127.0.0.1:8741"
for /f "usebackq delims=" %%U in (`powershell -NoProfile -Command "$b = (Get-Content -Raw config.json | ConvertFrom-Json).bind; if (-not $b) { $b = '127.0.0.1:8080' }; 'http://' + ($b -replace '^0\.0\.0\.0:', '127.0.0.1:' -replace '^\[::\]:', '[::1]:')"`) do set "URL=%%U"
echo XDCC Hub runs as long as this window is open. Close it to stop.
echo Address: %URL%
start "" /b cmd /c "ping -n 3 127.0.0.1 >nul & start %URL%"
xdcc-hub.exe config.json
echo.
echo XDCC Hub has stopped. If there is an error above, send a screenshot of it.
pause
