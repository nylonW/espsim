@echo off
cd /d "%~dp0"
if not exist "target\wasm32-unknown-unknown\release-guest\os_starter.wasm" (
    echo [1/2] Building starter OS WASM guest...
    cargo build -p os-starter --target wasm32-unknown-unknown --profile release-guest
)
if not exist "target\release\espemu.exe" (
    echo [2/2] Building emulator GUI...
    cargo build --release -p espemu
)
"target\release\espemu.exe" gui %*
if errorlevel 1 (
    echo.
    echo [ERROR] espemu exited with code %errorlevel%.
    pause
)
