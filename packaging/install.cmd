@echo off
setlocal
set "HERE=%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -Command "Expand-Archive -LiteralPath '%HERE%payload.zip' -DestinationPath '%HERE%payload' -Force; & '%HERE%payload\mydlm-setup.exe' install --source '%HERE%payload'"
if errorlevel 1 exit /b %ERRORLEVEL%
start "" /min "%LOCALAPPDATA%\Programs\MyDLM\mydlm-engine.exe"
start "" "%LOCALAPPDATA%\Programs\MyDLM\mydlm-app.exe"
exit /b 0
