@echo off
title XDCC Hub
cd /d "%~dp0"
echo XDCC Hub runs as long as this window is open. Close it to stop.
echo Address: http://127.0.0.1:8741
start "" /b cmd /c "ping -n 3 127.0.0.1 >nul & start http://127.0.0.1:8741"
xdcc-hub.exe config.json
echo.
echo XDCC Hub has stopped. If there is an error above, send a screenshot of it.
pause
