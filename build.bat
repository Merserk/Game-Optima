@echo off
setlocal
cd /d "%~dp0"

set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"

echo Building Game Optima (Rust + GPUI-Kit release)...
cargo build --release
if errorlevel 1 (
    echo Build failed!
    pause
    exit /b 1
)

echo.
echo Packaging "Game Optima.exe"...
copy /Y "target\release\game-optima.exe" "Game Optima.exe" >nul
if errorlevel 1 (
    echo Failed to copy output executable!
    pause
    exit /b 1
)

set "MT_EXE="
for /f "delims=" %%F in ('where /r "%ProgramFiles(x86)%\Windows Kits\10\bin" mt.exe 2^>nul ^| findstr /i "\\x64\\mt.exe"') do (
    set "MT_EXE=%%F"
)

if defined MT_EXE (
    echo Embedding administrator manifest with "%MT_EXE%"...
    "%MT_EXE%" -nologo -manifest "assets\GameOptima.manifest" -outputresource:"Game Optima.exe;#1"
    if errorlevel 1 (
        echo Warning: failed to embed manifest via mt.exe
    )
) else (
    echo Warning: Windows SDK mt.exe not found; skipped requireAdministrator manifest update.
)

echo.
echo Build complete! Output: "%~dp0Game Optima.exe"
pause
