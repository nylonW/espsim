<div align="center">

# espsim — ESP32-S3 AMOLED 1.75C Simulator & SDK

**Build, simulate, and profile 60 FPS Rust & C/LVGL firmware for the Waveshare ESP32-S3-Touch-AMOLED-1.75C — then flash the exact same HAL code to real silicon.**

[![CI — 60 FPS Gate](https://github.com/nylonW/espsim/actions/workflows/ci.yml/badge.svg)](https://github.com/nylonW/espsim/actions/workflows/ci.yml)
[![Rust + C/LVGL](https://img.shields.io/badge/SDK-Rust%20no__std%20%2B%20C%2FLVGL-4F8BFF?style=flat-square)](#build-your-own-os-or-lvgl-app)
[![License: MIT](https://img.shields.io/badge/License-MIT-34D399?style=flat-square)](LICENSE)

<br/>

<img src="docs/assets/hero_studio.jpg" alt="espsim — Waveshare ESP32-S3 AMOLED 1.75C Multi-Device Studio Simulator" width="100%"/>

<br/>

*HAL-level hardware-constrained simulator · Deterministic 240 MHz Xtensa LX7 cycle metering · Multi-Device Studio GUI · Built for humans & AI coding agents*

</div>

---

## Why This Exists (in 3 Seconds)

Generic PC simulators run your UI at 1000 FPS — then your firmware lags at 14 FPS on real hardware.

**`espsim` enforces the exact physical limits of the Waveshare ESP32-S3-Touch-AMOLED-1.75C:** if your OS or LVGL UI accidentally uses `f64` math, thrashes the 32 KB PSRAM DCache, misses the 16.67 ms TE scanline, or runs QSPI at 40 MHz — **it stutters, drops frames, and tears on screen just like the real watch.**

> **Simulator vs. ISA Emulator:** Like Apple's *iOS Simulator*, `espsim` is a **HAL-level hardware simulator** — it compiles your Rust or C/LVGL source to cycle-metered WebAssembly (`wasm32`) rather than interpreting raw Xtensa `.bin` flash dumps like QEMU. That makes it fast enough for live 60 FPS multi-device debugging, deterministic AI-agent loops, and 1:1 CO5300/PSRAM profiling — while [`waveshare-175c-hal::hw_drivers`](docs/FLASHING_HARDWARE.md) lets you compile the exact same OS to a real ESP32-S3 `.elf` / `.bin`.

### Real Simulator Output — 60 FPS vs. Real Hardware Bottlenecks

<table>
  <tr>
    <td align="center" width="33%">
      <img src="docs/assets/scene_60fps.png" width="220" alt="60 FPS Optimized Watchface"/><br/>
      <strong>✅ Locked 60 FPS (0 Tears)</strong><br/>
      <sub>Ping-pong SRAM strip DMA · Circular clip · <code>0 f64</code> · 877k cycles/frame</sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/assets/scene_f64_lag.png" width="220" alt="f64 Soft-Float Lag"/><br/>
      <strong>🐢 Real <code>f64</code> Soft-Float Lag</strong><br/>
      <sub>No <code>f64</code> FPU on ESP32-S3 · 31.4M cycles/frame · Auto-flagged by profiler</sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/assets/scene_tearing.png" width="220" alt="CO5300 TE Screen Tearing"/><br/>
      <strong>⚡ Real CO5300 Screen Tearing</strong><br/>
      <sub>Unsynced QSPI flush crossing the live 60 Hz AMOLED scanline</sub>
    </td>
  </tr>
</table>

---

## Key Features

- **Multi-Device Studio GUI (4× MSAA, DirectX 12 / Vulkan / OpenGL)**
  - **Left floating `DEVICES` sidebar**: run multiple watches side-by-side (e.g., `80 MHz` vs `40 MHz`, Rust OS vs C/LVGL demo), inline rename, power on/off, duplicate, delete via **right-click context menu**.
  - **Drag & Drop `.wasm`** anywhere on the window (or click **Load `.wasm`...**) + optional **Auto-Reload** whenever your build updates.
  - **Interactive 3D IMU Rig (QMI8658)**: drag the 3D watch to tilt Pitch/Roll/Yaw, trigger *Wrist Raise*, *Shake*, or *3D Spin*.
  - **Real Wi-Fi & BLE Cost**: toggle 2.4 GHz Wi-Fi (`-72 KB SRAM` + Core 0 ISR jitter + host HTTP bridge) and BLE 5.0 (`-42 KB SRAM` + simulated phone GATT peer) live.
  - **Real Local Clock**: virtual PCF85063 RTC syncs directly to your host machine's local time.
- **Rust `#![no_std]` + C / LVGL SDK**
  - Portable `waveshare-175c-hal` trait for Rust OSes + real CO5300/CST9217/QMI8658/AXP2101/PCF85063 register drivers for flashing `.bin`/`.elf` to real hardware.
  - Freestanding [`sdk/c/`](sdk/c/README.md) (`esp_hal.h` + `libc_stubs.c`) to run C, C++, LVGL 8/9, or SquareLine Studio UIs directly in `espsim`.
- **Deterministic AI-Agent CLI & 60 FPS CI Gate**
  - Run scripted touch/swipe/3D-IMU JSON scenarios headlessly, export circular PNG screenshots + JSON bottleneck diagnostics, and fail CI if FPS < 58 or tears > 0.

---

## 30-Second Quick Start

```bash
# 1. Add the WebAssembly guest target once
rustup target add wasm32-unknown-unknown

# 2. Build the #![no_std] starter OS & the espsim Studio simulator
cargo build -p os-starter --target wasm32-unknown-unknown --profile release-guest
cargo build --release -p espsim

# 3. Launch the Multi-Device Studio GUI (or double-click start_gui.bat on Windows)
./target/release/espsim gui
```

- **Touch & swipe** right on the circular AMOLED glass (or press `B` / click the side **BOOT** button) to cycle the 4 built-in showcase scenes.
- **Right-click** any watch in the left `DEVICES` sidebar to power on/off, rename, duplicate, or load another `.wasm`.
- Prefer OpenGL over DirectX 12 / Vulkan? Launch with `--renderer glow`.

---

## AI-Agent Closed-Loop Optimization Workflow

```mermaid
flowchart LR
    A["Edit Rust or C/LVGL OS"] --> B["Build wasm32 guest (~1s)"]
    B --> C["espsim run (headless 60 FPS gate)"]
    C --> D["Inspect perf_report.json & PNGs"]
    D -->|Bottlenecks found| A
```

```bash
./target/release/espsim run \
  --wasm target/wasm32-unknown-unknown/release-guest/os_starter.wasm \
  --frames 60 \
  --scenario scenarios/boot_60fps.json \
  --screenshot-dir out/screenshots \
  --report out/perf_report.json \
  --assert-min-fps 58.0 \
  --assert-max-tears 0
```

See [AGENTS.md](AGENTS.md) for the complete AI-agent playbook and ESP32-S3 60 FPS checklist.

---

## Build Your Own OS or LVGL App

### Option A — `#![no_std]` Rust OS (Simulates in `espsim` & Flashes to Real Hardware)

Install `espsim` globally once (or grab a prebuilt binary from GitHub Releases):
```bash
cargo install --path crates/espsim
```

Depend on the zero-dependency `#![no_std]` board HAL in your OS repo's `Cargo.toml`:
```toml
[dependencies]
waveshare-175c-hal = { git = "https://github.com/nylonW/espsim" }
```

Export `os_init` and `os_frame`, build for `wasm32-unknown-unknown`, and drag & drop your `.wasm` onto `espsim` (or run `espsim gui --wasm my_os.wasm`). When ready for real silicon, wire `waveshare_175c_hal::hw_drivers::WaveshareHardwareBoard` and flash with `espflash` — see **[docs/FLASHING_HARDWARE.md](docs/FLASHING_HARDWARE.md)**.

### Option B — C / C++ / LVGL / SquareLine Studio

Use the freestanding C header and stubs in **[sdk/c/README.md](sdk/c/README.md)** (`zig cc -target wasm32-freestanding`) to compile existing C/LVGL firmware (such as official Waveshare LVGL demos) straight into a `.wasm` and drop it onto `espsim`.

### Option C — Run & Test on Android (Real Accelerometer, Gyroscope & Touch)

Run the exact same 1:1 hardware-constrained simulator natively on an Android phone with live **Accelerometer + Gyroscope** mapped to the QMI8658 IMU, 2-point capacitive touch, Volume keys mapped to BOOT/PWR, real battery & RTC sync, and instant `.wasm` hot-reload:

```bash
./scripts/run-android.sh --wasm ../amide-esp-os/target/wasm32-unknown-unknown/release-guest/amide_esp_os.wasm
```

See **[docs/ANDROID.md](docs/ANDROID.md)** for full setup, APK build flags, and hot-reload instructions.

---

<details>
<summary><strong>Hardware Specs Enforced 1:1 & Repository Layout</strong> (click to expand)</summary>

<br/>

| Subsystem | Real Waveshare 1.75C Spec | Enforced by `espsim` |
| :--- | :--- | :--- |
| **MCU** | Dual-Core Xtensa LX7 @ **240 MHz** | **4,000,000 cycles / 60 Hz frame** · Basic-block WASM cycle metering (`i32.div` = 32 cyc, hardware `f32` = 2 cyc, **software `f64` = 48–115 cyc**) |
| **Internal SRAM** | **512 KB** total | Hard linker cap (`--max-memory=524288`, 32 KB stack) + ~128 KB system, **72 KB Wi-Fi**, **42 KB BLE** |
| **Octal PSRAM** | **8 MB** @ 80 MHz OPI DDR | Full **32 KB 4-way LRU DCache** (32 B lines), **42-cycle** miss (+**18 cycles** under MSPI/QSPI DMA contention) |
| **Display** | **Chipone CO5300** 466×466 AMOLED | **80 MHz** (~37.2 MB/s ≈ 11.7 ms RGB565) vs **40 MHz** (~18.6 MB/s ≈ 23.4 ms) QSPI GDMA, async ping-pong overlap, 2-px even `CASET`/`RASET` check, **60 Hz TE scanline & real tearing** |
| **Sensors & I/O** | **CST9217** touch, **QMI8658** 3D IMU, **AXP2101** PMIC, **PCF85063** RTC, **BOOT / PWR** | 400 kHz I2C bus latencies, 3D gravity/gyro physics, luminance-aware AMOLED mW power model, host local clock |
| **Wireless** | **2.4 GHz Wi-Fi** & **BLE 5.0** | Real SRAM reservation, Core 0 ISR jitter, virtual AP scan, HTTP bridge, BLE GATT peer simulator |

```text
crates/
├── waveshare-175c-hal/  # Portable #![no_std] BoardHal trait, pinout, RGB565, WASM ABI & real CO5300/I2C drivers
├── esp32s3-soc/         # 1:1 VirtualBoard physics (CO5300 QSPI+TE, 32KB DCache, 3D IMU, Radios, Profiler)
├── esp32s3-wasm-vm/     # Xtensa LX7 basic-block cycle rewriter + wasmtime Cranelift JIT runner
├── os-starter/          # #![no_std] demo OS (60 FPS Watchface + f64 / PSRAM / TE Tearing stress tests)
├── espsim/              # Minimalist 4× MSAA Multi-Device Studio GUI + Headless AI-Agent CLI
└── espsim-android/      # JNI native library (`libespsim_android.so`) for Android ARM64 / x86_64
android/                 # Native Android app (real Accelerometer/Gyro, multi-touch, BLE/Wi-Fi, .wasm loader)
scripts/                 # One-command Android build & ADB deploy/hot-reload scripts
sdk/c/                   # Freestanding C / C++ / LVGL SDK (esp_hal.h, libc_stubs.c, sysroot_inc/)
docs/                    # Hardware flashing guide (FLASHING_HARDWARE.md), Android guide (ANDROID.md) & assets
```

</details>

## License

MIT — see [LICENSE](LICENSE).
