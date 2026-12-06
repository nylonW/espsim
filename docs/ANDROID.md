# Running `espsim` on Android (Real Accelerometer, Gyroscope & Touch)

`espsim` includes a native Android app (`android/`) powered by the exact same Rust 1:1 hardware physics engine (`esp32s3-soc`) and deterministic Xtensa LX7 cycle-metered WASM VM (`esp32s3-wasm-vm`) via JNI (`crates/espsim-android`).

You can test **AmideOS**, `os-starter`, or any custom Rust / C / LVGL `.wasm` OS directly on your Android phone with **real physical motion sensors** — tilting your phone controls the 2D Spirit Level, Marble Labyrinth, and QMI8658 pedometer in real time at 60 FPS!

---

## Hardware Sensor & Peripheral Mapping

| ESP32-S3-1.75C Hardware | Android Phone Hardware |
| :--- | :--- |
| **CO5300 466×466 Circular AMOLED** | Circularly clipped 60 Hz `Choreographer`-paced AMOLED viewport + optional TE tear scanline overlay |
| **QMI8658 6-axis IMU** (`I2C 0x6B`) | Live `Sensor.TYPE_ACCELEROMETER` (`g`) + `Sensor.TYPE_GYROSCOPE` (`°/s`) at `SENSOR_DELAY_GAME` (plus virtual drag pad, *Shake*, *Wrist Raise*, and *Flat* override) |
| **CST9217 2-point Touch** (`I2C 0x5A`) | 1:1 2-point multi-touch mapped directly onto the circular 466×466 watch glass |
| **BOOT (`GPIO 0`) & PWR Buttons** | Clickable right-bezel **BOOT** / **PWR** buttons **and** physical phone **Volume Down** (`BOOT`) / **Volume Up** (`PWR`) keys |
| **AXP2101 PMIC** (`I2C 0x34`) | Live Android battery level, charging state, and USB VBUS status |
| **PCF85063 RTC** (`I2C 0x51`) | Live Android local wall-clock time & timezone offset |
| **Wi-Fi HTTP/HTTPS Bridge** | Non-blocking `HttpURLConnection` bridge (real HTTP & HTTPS requests from guest OS!) |
| **Hardware Knobs & Profiler** | Live 80/40 MHz QSPI, Wi-Fi (-72 KB), BLE (-42 KB + GATT injector), Dual-Core, frametime graph, `f64` cycle alert, PSRAM DCache hit %, and UART0 serial console |

---

## Prerequisites

1. **Rust toolchain** with Android + WebAssembly targets:
   ```bash
   rustup target add wasm32-unknown-unknown aarch64-linux-android
   ```
   *(Add `x86_64-linux-android` as well if testing on an x86_64 Android Emulator.)*
2. **JDK 17+** (e.g. Homebrew `openjdk@17` or Android Studio's JBR).
3. **Android SDK (API 35)** + **Android NDK (r27 / r28)** + `adb` (platform-tools):
   ```bash
   sdkmanager --sdk_root="$ANDROID_HOME" "ndk;28.2.13676358"
   ```

---

## Quick Start: Build, Install & Run on Your Phone

Connect your Android phone over USB (with USB Debugging enabled) and run:

```bash
# Build & launch with the built-in os_starter.wasm
./scripts/run-android.sh

# Build & launch with AmideOS (or any custom .wasm OS!)
./scripts/run-android.sh --wasm ../amide-esp-os/target/wasm32-unknown-unknown/release-guest/amide_esp_os.wasm
```

### Fast `.wasm` Hot-Reload (< 1 second!)

After editing your `#![no_std]` OS, you do **not** need to rebuild or reinstall the APK — just rebuild your `.wasm` and push it straight to the running app:

```bash
# 1. Rebuild your guest OS
(cd ../amide-esp-os && cargo build --target wasm32-unknown-unknown --profile release-guest)

# 2. Hot-reload onto the phone
./scripts/run-android.sh --hot-reload --wasm ../amide-esp-os/target/wasm32-unknown-unknown/release-guest/amide_esp_os.wasm
```

You can also open any `.wasm` file stored on your phone from inside the app via **OS & Log → Open .wasm...**.

---

## Building the APK Only

```bash
# Debug APK (arm64-v8a)
./scripts/build-android.sh

# Debug APK with both arm64-v8a (phones) and x86_64 (emulators)
./scripts/build-android.sh --all-abis

# Bundle extra .wasm guests inside assets/os/
./scripts/build-android.sh --wasm ../amide-esp-os/target/wasm32-unknown-unknown/release-guest/amide_esp_os.wasm
```

The generated APK is written to `android/app/build/outputs/apk/debug/app-debug.apk`.
