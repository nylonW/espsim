# Waveshare ESP32-S3-Touch-AMOLED-1.75C — 1:1 Hardware Emulator

[![CI](https://img.shields.io/badge/CI-60%20FPS%20Gate-34D399?style=flat-square)](#github-actions-ci)
[![Rust](https://img.shields.io/badge/Rust-no__std%20%2B%20WASM%20JIT-4F8BFF?style=flat-square)](#architecture)
[![License: MIT](https://img.shields.io/badge/License-MIT-A78BFA?style=flat-square)](LICENSE)

A **1:1 hardware-constrained emulator** for the **Waveshare ESP32-S3-Touch-AMOLED-1.75C** built in Rust so developers and AI coding agents can write `#![no_std]` Rust operating systems and deterministically optimize for **60 FPS** before flashing real hardware.

If your OS runs `f64` math in a hot loop, thrashes the 32 KB PSRAM DCache, misses the 16.67 ms TE scanline deadline, or drops QSPI to 40 MHz — **it stutters, drops frames, and tears on screen identically to the real ESP32-S3 board.**

---

## Emulated Hardware Limits (1:1 ESP32-S3R8 + CO5300)

| Subsystem | Real Board Spec | Enforced by Emulator |
| :--- | :--- | :--- |
| **MCU** | Dual-Core Xtensa LX7 @ **240 MHz** | **4,000,000 cycles / 60 Hz frame**. Deterministic WASM basic-block cycle rewriter (`i32.div` = 32 cyc, hardware `f32` = 2 cyc, **software `f64` = 48–115 cyc**!) |
| **Internal SRAM** | **512 KB** total | Hard linker cap (`--max-memory=524288`, 32 KB stack) + real reservations (~128 KB system, **72 KB Wi-Fi**, **42 KB BLE**) |
| **Octal PSRAM** | **8 MB** @ 80 MHz OPI DDR | Full **32 KB 4-way LRU DCache** (32 B lines), **42-cycle** miss penalty (+**18 cycles** during MSPI/QSPI DMA contention) |
| **Display** | **Chipone CO5300** 466×466 round AMOLED | **80 MHz** (~37.2 MB/s ≈ 11.7 ms RGB565) vs **40 MHz** (~18.6 MB/s ≈ 23.4 ms) QSPI GDMA, async ping-pong overlap, 2-px even `CASET`/`RASET` alignment check, **60 Hz scanline + real TE horizontal tearing** |
| **Touch & Buttons** | **CST9217** (`I2C 0x5A`), **BOOT** (`GPIO 0`), **PWR** | 2-point touch over I2C (~185 µs), clickable side buttons & keyboard shortcuts (`B`, `P`, `Space`) |
| **3D IMU** | **QMI8658** 6-axis Accel + Gyro (`I2C 0x6B`) | Interactive 3D drag rig (Pitch/Roll/Yaw), gravity vector projection, real angular velocity, *Wrist Raise*, *Shake*, *3D Spin* |
| **PMIC & RTC** | **AXP2101** (`0x34`), **PCF85063** (`0x51`) | Battery %, USB VBUS, real-time mW power model (AMOLED scales with lit pixel luminance!), virtual calendar clock |
| **Wireless** | **2.4 GHz Wi-Fi** & **Bluetooth 5 LE** | Real SRAM footprint, Core 0 radio ISR jitter, power draw, plus simulated BLE smartphone GATT message injector |

---

## Architecture

```text
crates/
├── waveshare-175c-hal/  # Portable #![no_std] BoardHal trait, pinout, RGB565 helpers, WASM ABI
├── esp32s3-soc/         # 1:1 VirtualBoard physics (CO5300 QSPI+TE, 32KB DCache, 3D IMU, Radios, Profiler)
├── esp32s3-wasm-vm/     # Xtensa LX7 basic-block cycle rewriter + wasmtime Cranelift JIT runner
├── os-starter/          # #![no_std] demo OS (60 FPS Watchface + f64 / PSRAM / TE Tearing stress tests)
└── espemu/              # Minimalist 4× MSAA DX12/Vulkan/OpenGL GUI + Headless AI-Agent CLI
```

---

## Quick Start

### Prerequisites
- Rust stable toolchain + WebAssembly target:
  ```bash
  rustup target add wasm32-unknown-unknown
  ```

### 1. Build the `#![no_std]` starter OS & emulator
```bash
cargo build -p os-starter --target wasm32-unknown-unknown --profile release-guest
cargo build --release -p espemu
```

### 2. Launch the Interactive Desktop GUI
```bash
./target/release/espemu gui
```
*(On Windows you can also double-click `start_gui.bat`.)*

- **Touch / Drag** directly on the circular 1.75" AMOLED glass (swipe left/right or press **BOOT** / `B` to cycle the 4 built-in scenes: `60 FPS Watch`, `f64 Soft-Float Lag`, `PSRAM Cache Thrash`, `TE Tearing`).
- **Top-right floating card**: live FPS, smooth Catmull-Rom frametime curve, 3D IMU drag rig, Wi-Fi/BLE/QSPI knobs, and UART0 serial console.
- **Bottom icon dock**: quick Play/Pause, Step, Next Scene, 3D IMU, Wi-Fi, BLE, 80/40 MHz QSPI toggle, Reload OS, Snapshot PNG, and Inspector toggle.
- Pass `--renderer glow` if you prefer OpenGL over the default DirectX 12 / Vulkan (`wgpu`) backend.

### 3. Headless CLI & AI-Agent Closed-Loop Benchmarks
```bash
./target/release/espemu run \
  --wasm target/wasm32-unknown-unknown/release-guest/os_starter.wasm \
  --frames 60 \
  --scenario scenarios/boot_60fps.json \
  --screenshot-dir out/screenshots \
  --report out/perf_report.json \
  --assert-min-fps 58.0 \
  --assert-max-tears 0
```
See [AGENTS.md](AGENTS.md) for the complete AI-agent optimization workflow, JSON report schema, and 60 FPS hardware checklist.

---

## Writing Your Own OS in a Separate Repository

Install the emulator binary globally once:
```bash
cargo install --path crates/espemu
```

Then in your own OS repository's `Cargo.toml`, depend only on the zero-dependency `#![no_std]` HAL:
```toml
[dependencies]
waveshare-175c-hal = { git = "https://github.com/nylonW/espemulator" }
```
Add `.cargo/config.toml` to enforce the real 512 KB ESP32-S3 Internal SRAM cap on `wasm32-unknown-unknown`, export `os_init` and `os_frame`, build, and run directly:
```bash
cargo build --target wasm32-unknown-unknown --profile release-guest
espemu gui --wasm target/wasm32-unknown-unknown/release-guest/my_os.wasm
```

---

## GitHub Actions CI

- [`.github/workflows/ci.yml`](.github/workflows/ci.yml) runs `rustfmt`, `clippy -D warnings`, SoC physics unit tests, cross-platform builds (Linux & Windows), and executes the deterministic **60 FPS / 0-tear headless gate** with uploaded PNG screenshots & JSON reports.
- [`.github/workflows/release.yml`](.github/workflows/release.yml) builds and publishes prebuilt archives for Windows, Linux, and macOS whenever a `v*` tag is pushed.

## License

MIT — see [LICENSE](LICENSE).
