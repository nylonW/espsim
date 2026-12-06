#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ANDROID_DIR="$ROOT_DIR/android"

BUILD_TYPE="debug"
ABIS=("arm64-v8a")
EXTRA_WASMS=()
API_LEVEL=26

resolve_abs_path() {
  local p="$1"
  if [ -f "$p" ]; then
    echo "$(cd "$(dirname "$p")" && pwd)/$(basename "$p")"
  else
    echo "$p"
  fi
}

while [ $# -gt 0 ]; do
  case "$1" in
    --release)
      BUILD_TYPE="release"
      shift
      ;;
    --all-abis)
      ABIS=("arm64-v8a" "x86_64")
      shift
      ;;
    --abi)
      if [ $# -lt 2 ]; then
        echo "ERROR: --abi requires a value (arm64-v8a or x86_64)" >&2
        exit 1
      fi
      ABIS=("$2")
      shift 2
      ;;
    --wasm)
      if [ $# -lt 2 ]; then
        echo "ERROR: --wasm requires a file path" >&2
        exit 1
      fi
      EXTRA_WASMS+=("$(resolve_abs_path "$2")")
      shift 2
      ;;
    -h|--help)
      cat <<EOF
Usage: $(basename "$0") [options]
  --wasm <path>     Bundle an extra .wasm OS into assets/os/ (repeatable)
  --abi <abi>       Target a single Android ABI (arm64-v8a or x86_64; default: arm64-v8a)
  --all-abis        Build both arm64-v8a (physical phones) and x86_64 (emulators)
  --release         Build release APK instead of debug APK
EOF
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 1
      ;;
  esac
done

# Auto-discover cargo/rustup (supports standard rustup + Homebrew rustup on macOS)
for p in "/opt/homebrew/opt/rustup/bin" "$HOME/.cargo/bin"; do
  if [ -d "$p" ] && [[ ":$PATH:" != *":$p:"* ]]; then
    export PATH="$p:$PATH"
  fi
done

# Auto-discover JDK 17+ if JAVA_HOME is not set
if [ -z "${JAVA_HOME:-}" ]; then
  for candidate in \
    "/opt/homebrew/opt/openjdk@17" \
    "/opt/homebrew/opt/openjdk@21" \
    "/usr/local/opt/openjdk@17" \
    "/Applications/Android Studio.app/Contents/jbr/Contents/Home" \
    "/usr/lib/jvm/java-17-openjdk-amd64" \
    "/usr/lib/jvm/java-21-openjdk-amd64"; do
    if [ -x "$candidate/bin/java" ]; then
      export JAVA_HOME="$candidate"
      break
    fi
  done
fi
if [ -n "${JAVA_HOME:-}" ]; then
  export PATH="$JAVA_HOME/bin:$PATH"
fi

# Auto-discover Android SDK
if [ -z "${ANDROID_HOME:-}" ]; then
  for candidate in "$HOME/Library/Android/sdk" "$HOME/Android/Sdk"; do
    if [ -d "$candidate" ]; then
      export ANDROID_HOME="$candidate"
      break
    fi
  done
fi
if [ -z "${ANDROID_HOME:-}" ] || [ ! -d "$ANDROID_HOME" ]; then
  echo "ERROR: ANDROID_HOME not found. Set ANDROID_HOME to your Android SDK directory." >&2
  exit 1
fi
export ANDROID_SDK_ROOT="$ANDROID_HOME"

# Auto-discover latest installed NDK
if [ -z "${ANDROID_NDK_HOME:-}" ] && [ -d "$ANDROID_HOME/ndk" ]; then
  LATEST_NDK="$(ls -1 "$ANDROID_HOME/ndk" | sort -V | tail -n 1)"
  if [ -n "$LATEST_NDK" ]; then
    export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/$LATEST_NDK"
  fi
fi
if [ -z "${ANDROID_NDK_HOME:-}" ] || [ ! -d "$ANDROID_NDK_HOME" ]; then
  echo "ERROR: Android NDK not found under $ANDROID_HOME/ndk." >&2
  echo "Install it with: sdkmanager --sdk_root=\"$ANDROID_HOME\" \"ndk;28.2.13676358\"" >&2
  exit 1
fi

HOST_OS="$(uname -s)"
case "$HOST_OS" in
  Darwin) PREBUILT_HOST="darwin-x86_64" ;;
  Linux)  PREBUILT_HOST="linux-x86_64" ;;
  *)      echo "ERROR: Unsupported host OS: $HOST_OS" >&2; exit 1 ;;
esac

NDK_BIN="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$PREBUILT_HOST/bin"
if [ ! -d "$NDK_BIN" ]; then
  echo "ERROR: NDK LLVM toolchain not found at $NDK_BIN" >&2
  exit 1
fi

echo "==> [1/3] Building bundled os_starter.wasm..."
cd "$ROOT_DIR"
cargo build -p os-starter --target wasm32-unknown-unknown --profile release-guest

ASSETS_OS_DIR="$ANDROID_DIR/app/src/main/assets/os"
mkdir -p "$ASSETS_OS_DIR"
rm -f "$ASSETS_OS_DIR"/*.wasm
cp "$ROOT_DIR/target/wasm32-unknown-unknown/release-guest/os_starter.wasm" "$ASSETS_OS_DIR/os_starter.wasm"

if [ ${#EXTRA_WASMS[@]} -gt 0 ]; then
  for wasm_path in "${EXTRA_WASMS[@]}"; do
    if [ ! -f "$wasm_path" ]; then
      echo "ERROR: WASM file not found: $wasm_path" >&2
      exit 1
    fi
    cp "$wasm_path" "$ASSETS_OS_DIR/$(basename "$wasm_path")"
    echo "    Bundled $(basename "$wasm_path")"
  done
fi

echo "==> [2/3] Cross-compiling libespsim_android.so (${ABIS[*]})..."
# Clean jniLibs first so switching between --all-abis and single --abi never packages stale .so files
rm -rf "$ANDROID_DIR/app/src/main/jniLibs"
for abi in "${ABIS[@]}"; do
  case "$abi" in
    arm64-v8a)
      RUST_TARGET="aarch64-linux-android"
      CLANG_PREFIX="aarch64-linux-android"
      ENV_SUFFIX="aarch64_linux_android"
      UPPER_SUFFIX="AARCH64_LINUX_ANDROID"
      ;;
    x86_64)
      RUST_TARGET="x86_64-linux-android"
      CLANG_PREFIX="x86_64-linux-android"
      ENV_SUFFIX="x86_64_linux_android"
      UPPER_SUFFIX="X86_64_LINUX_ANDROID"
      ;;
    *)
      echo "ERROR: Unsupported ABI '$abi' (supported: arm64-v8a, x86_64)" >&2
      exit 1
      ;;
  esac

  if ! rustup target list --installed | grep -q "^${RUST_TARGET}$"; then
    echo "    Adding Rust target $RUST_TARGET..."
    rustup target add "$RUST_TARGET"
  fi

  CLANG="$NDK_BIN/${CLANG_PREFIX}${API_LEVEL}-clang"
  export "CC_${ENV_SUFFIX}=$CLANG"
  export "AR_${ENV_SUFFIX}=$NDK_BIN/llvm-ar"
  export "CARGO_TARGET_${UPPER_SUFFIX}_LINKER=$CLANG"
  export "CARGO_TARGET_${UPPER_SUFFIX}_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384"

  cargo build -p espsim-android --target "$RUST_TARGET" --release

  JNI_OUT="$ANDROID_DIR/app/src/main/jniLibs/$abi"
  mkdir -p "$JNI_OUT"
  cp "$ROOT_DIR/target/$RUST_TARGET/release/libespsim_android.so" "$JNI_OUT/libespsim_android.so"
  echo "    Installed $JNI_OUT/libespsim_android.so"
done

echo "==> [3/3] Assembling Android APK ($BUILD_TYPE)..."
cat > "$ANDROID_DIR/local.properties" <<EOF
sdk.dir=$ANDROID_HOME
EOF

cd "$ANDROID_DIR"
if [ "$BUILD_TYPE" = "release" ]; then
  ./gradlew assembleRelease
  APK_PATH="$ANDROID_DIR/app/build/outputs/apk/release/app-release-unsigned.apk"
else
  ./gradlew assembleDebug
  APK_PATH="$ANDROID_DIR/app/build/outputs/apk/debug/app-debug.apk"
fi

echo ""
echo "SUCCESS! APK built at:"
echo "  $APK_PATH"
