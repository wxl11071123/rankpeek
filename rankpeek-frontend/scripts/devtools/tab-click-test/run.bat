@echo off
chcp 65001 >nul
cd /d "%~dp0"

REM DSH/VS Code 这类环境会带 ELECTRON_RUN_AS_NODE=1，不清掉 electron 会当普通 node 跑并立刻崩。
set ELECTRON_RUN_AS_NODE=
set ELECTRON_NO_ATTACH_CONSOLE=

set MODE=%1
if "%MODE%"=="" set MODE=A
set SECS=%2
if "%SECS%"=="" set SECS=150

set EXE=%~dp0..\..\..\node_modules\electron\dist\electron.exe
if not exist "%EXE%" (
  echo [错误] 找不到 electron.exe：%EXE%
  pause
  exit /b 1
)

echo ============================================================
echo  TAB 点击可达性实验 v2
echo  模式 %MODE%   时长 %SECS%s   日志 %~dp0tab-click-test.log
echo  窗口内: Ctrl+Alt+1/2/3/4 切模式, Ctrl+Alt+0 退出
echo ============================================================
"%EXE%" "%~dp0main.js" --mode=%MODE% --seconds=%SECS%
echo.
echo 进程已退出，日志在 tab-click-test.log
pause
