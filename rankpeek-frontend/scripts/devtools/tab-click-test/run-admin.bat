@echo off
chcp 65001 >nul
cd /d "%~dp0"
set MODE=%1
if "%MODE%"=="" set MODE=A
set SECS=%2
if "%SECS%"=="" set SECS=1800
echo ============================================================
echo  以管理员身份启动 TAB 实验（会弹 UAC，请点"是"）
echo  模式 %MODE%   时长 %SECS%s
echo  用途：游戏是提权跑的，提权后读键才可靠（UIPI 对照）
echo ============================================================
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0run-admin.ps1" %MODE% %SECS%
echo.
echo 若已弹出 UAC 并允许，窗口会在几秒内起来。
pause
