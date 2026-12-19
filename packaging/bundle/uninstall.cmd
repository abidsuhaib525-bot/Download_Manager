@echo off
setlocal
set "HERE=%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -Command "Expand-Archive -LiteralPath '%HERE%payload.zip' -DestinationPath '%HERE%payload' -Force; & '%HERE%payload\mydlm-setup.exe' uninstall"
exit /b %ERRORLEVEL%
