#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ANDROID_DIR="$ROOT_DIR/android"
APK_PATH="$ANDROID_DIR/app/build/outputs/apk/debug/app-debug.apk"
PKG="com.espsim.android"
ACTIVITY="$PKG/.MainActivity"

WASM_PATH=""
HOT_RELOAD=false
SERIAL=""
BUILD_ARGS=()

while [ $# -gt 0 ]; do
  case "$1" in
    --wasm)
      if [ $# -lt 2 ]; then
        echo "ERROR: --wasm requires a file path" >&2
        exit 1
      fi
      if [ -f "$2" ]; then
        WASM_PATH="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"
      else
        WASM_PATH="$2"
      fi
      shift 2
      ;;
    --hot-reload)
      HOT_RELOAD=true
      shift
      ;;
    -s|--serial)
      SERIAL="$2"
      shift 2
      ;;
    --all-abis|--abi)
      BUILD_ARGS+=("$1")
      if [ "$1" = "--abi" ]; then
        BUILD_ARGS+=("$2")
        shift
      fi
      shift
      ;;
    -h|--help)
      cat <<EOF
Usage: $(basename "$0") [options]
  --wasm <path>     Bundle and launch this .wasm OS on the connected Android device
  --hot-reload      Skip rebuilding/reinstalling APK; just push --wasm and relaunch
  -s <serial>       Target a specific adb device serial
EOF
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 1
      ;;
  esac
done

ADB=(adb)
if [ -n "$SERIAL" ]; then
  ADB+=(-s "$SERIAL")
fi

# Verify a device is connected
if ! "${ADB[@]}" get-state >/dev/null 2>&1; then
  echo "ERROR: No Android device/emulator connected via adb." >&2
  "${ADB[@]}" devices
  exit 1
fi

if [ "$HOT_RELOAD" = false ]; then
  CMD=("$ROOT_DIR/scripts/build-android.sh")
  if [ -n "$WASM_PATH" ]; then
    CMD+=(--wasm "$WASM_PATH")
  fi
  if [ ${#BUILD_ARGS[@]} -gt 0 ]; then
    CMD+=("${BUILD_ARGS[@]}")
  fi
  "${CMD[@]}"
  echo "==> Installing APK on Android device..."
  "${ADB[@]}" install -r "$APK_PATH"
fi

if [ -n "$WASM_PATH" ]; then
  if [ ! -f "$WASM_PATH" ]; then
    echo "ERROR: WASM file not found: $WASM_PATH" >&2
    exit 1
  fi
  REMOTE_DIR="/sdcard/Android/data/$PKG/files"
  REMOTE_WASM="$REMOTE_DIR/os.wasm"
  "${ADB[@]}" shell "mkdir -p '$REMOTE_DIR'"
  echo "==> Pushing $(basename "$WASM_PATH") -> $REMOTE_WASM"
  "${ADB[@]}" push "$WASM_PATH" "$REMOTE_WASM"
  echo "==> Launching $ACTIVITY with $REMOTE_WASM"
  "${ADB[@]}" shell am start -n "$ACTIVITY" --es wasm "$REMOTE_WASM"
else
  echo "==> Launching $ACTIVITY"
  "${ADB[@]}" shell am start -n "$ACTIVITY"
fi
