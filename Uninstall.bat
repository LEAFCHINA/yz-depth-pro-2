@echo off
chcp 65001 >nul
setlocal
echo ============================================================================
echo  YZ Depth pro2 -- Uninstaller (Windows x64)
echo  YZ Depth pro2 -- 卸载向导 (Windows x64)
echo ============================================================================
echo.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\uninstall.ps1"
set "RC=%ERRORLEVEL%"
echo.
if not "%RC%"=="0" (
    echo [ERROR] Uninstall failed with exit code %RC%. / 卸载失败，退出码 %RC%。
) else (
    echo [OK] Done! You can safely close this window. / 完成！可以安全关闭此窗口。
)
pause
exit /b %RC%
