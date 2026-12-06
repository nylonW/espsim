@echo off
cd /d "%~dp0"
if not exist "target\wasm32-unknown-unknown\release-guest\os_starter.wasm" (
    echo [1/2] Building starter OS WASM guest...
    cargo build -p os-starter --target wasm32-unknown-unknown --profile release-guest
)
if not exist "target\release\espsim.exe" (
    echo [2/2] Building espsim Studio GUI...
    cargo build --release -p espsim
)
"target\release\espsim.exe" gui %*
if errorlevel 1 (
    echo.
    echo [ERROR] espsim exited with code %errorlevel%.
    pause
)
