@echo off
rem Dev stack launcher used by the "Waddle (Dev)" shortcut (scripts\start-waddle.ps1 -Dev).
rem PATH (yt-dlp, ffmpeg, opencode) is set by start-waddle.ps1; this adds cargo and starts tauri dev.
for /f "tokens=2*" %%a in ('reg query "HKCU\Environment" /v JAMENDO_CLIENT_ID 2^>nul') do set JAMENDO_CLIENT_ID=%%b
if "%CARGO_HOME%"=="" set CARGO_HOME=D:\cargo
if "%RUSTUP_HOME%"=="" set RUSTUP_HOME=D:\rustup
if "%CARGO_TARGET_DIR%"=="" set CARGO_TARGET_DIR=D:\waddle-target
if "%LIBCLANG_PATH%"=="" set LIBCLANG_PATH=D:\LLVM-full\clang+llvm-20.1.8-x86_64-pc-windows-msvc\bin
if exist "D:\VS2022BuildTools\VC\Auxiliary\Build\vcvarsall.bat" call "D:\VS2022BuildTools\VC\Auxiliary\Build\vcvarsall.bat" x64 >nul
set PATH=%CARGO_HOME%\bin;%PATH%
cd /d "%~dp0.."
pnpm tauri dev > "%CARGO_TARGET_DIR%\tauri-dev.log" 2>&1
