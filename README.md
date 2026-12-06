<div align="center">

# ESP32-S3 AMOLED 1.75C Studio

**Write a `#![no_std]` Rust OS for the Waveshare ESP32-S3-Touch-AMOLED-1.75C — and optimize it to locked 60 FPS before ever touching USB-C.**

[![CI — 60 FPS Gate](https://github.com/nylonW/espemulator/actions/workflows/ci.yml/badge.svg)](https://github.com/nylonW/espemulator/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-no__std%20%2B%20WASM%20JIT-4F8BFF?style=flat-square)](#architecture)
[![License: MIT](https://img.shields.io/badge/License-MIT-34D399?style=flat-square)](LICENSE)

<br/>

<img src="docs/assets/hero_studio.jpg" alt="Waveshare ESP32-S3 AMOLED 1.75C Multi-Device Studio Emulator" width="100%"/>

<br/>

*1:1 hardware-constrained board emulator · Deterministic 240 MHz Xtensa LX7 cycle metering · Multi-Device GUI · Built for humans & AI coding agents*

</div>

---

## Why This Exists (in 3 Seconds)

Desktop simulators run your UI at 1000 FPS — then your code lags at 14 FPS on real silicon.

**This emulator enforces the exact physical limits of the Waveshare ESP32-S3-Touch-AMOLED-1.75C:** if your Rust OS accidentally uses `f64` math, thrashes the 32 KB PSRAM DCache, misses the 16.67 ms TE scanline, or runs QSPI at 40 MHz — **it stutters, drops frames, and tears on screen just like the real watch.**

### Real Emulator Output — 60 FPS vs. Real Hardware Bottlenecks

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
  - **Left floating `DEVICES` sidebar**: run multiple watches side-by-side (e.g., `80 MHz` vs `40 MHz`, or two different OS builds), inline rename, power on/off, duplicate, delete via **right-click context menu**.
  - **Drag & Drop `.wasm`** anywhere on the window (or click **Load `.wasm`...**) + optional **Auto-Reload** whenever `cargo build` rebuilds your OS.
  - **Interactive 3D IMU Rig (QMI8658)**: drag the 3D watch to tilt Pitch/Roll/Yaw, trigger *Wrist Raise*, *Shake*, or *3D Spin*.
  - **Real Wi-Fi & BLE Cost**: toggle 2.4 GHz Wi-Fi (`-72 KB SRAM` + Core 0 ISR jitter) and BLE 5.0 (`-42 KB SRAM` + simulated phone GATT sender) live.
  - **Real Local Clock**: virtual PCF85063 RTC syncs directly to your machine's local time.
- **Deterministic AI-Agent CLI & 60 FPS CI Gate**
  - Run scripted touch/swipe/3D-IMU JSON scenarios headlessly, export circular PNG screenshots + JSON bottleneck diagnostics, and fail CI if FPS < 58 or tears > 0.

---

## 30-Second Quick Start

```bash
# 1. Add the WebAssembly guest target once
rustup target add wasm32-unknown-unknown

# 2. Build the #![no_std] starter OS & the Studio emulator
cargo build -p os-starter --target wasm32-unknown-unknown --profile release-guest
cargo build --release -p espemu

# 3. Launch the Multi-Device Studio GUI (or double-click start_gui.bat on Windows)
./target/release/espemu gui
```

- **Touch & swipe** right on the circular AMOLED glass (or press `B` / click the side **BOOT** button) to cycle the 4 built-in showcase scenes.
- **Right-click** any watch in the left `DEVICES` sidebar to power on/off, rename, duplicate, or flash another `.wasm` OS.
- Prefer OpenGL over DirectX 12 / Vulkan? Launch with `--renderer glow`.

---

## AI-Agent Closed-Loop Optimization Workflow

```mermaid
flowchart LR
    A["Edit #![no_std] Rust OS"] --> B["Build wasm32 guest (~1s)"]
    B --> C["espemu run (headless 60 FPS gate)"]
    C --> D["Inspect perf_report.json & PNGs"]
    D -->|Bottlenecks found| A
```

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

See [AGENTS.md](AGENTS.md) for the complete AI-agent playbook and ESP32-S3 60 FPS checklist.

---

## Build Your Own OS in a Separate Repository

Install `espemu` globally once:
```bash
cargo install --path crates/espemu
```

Depend only on the zero-dependency `#![no_std]` HAL in your OS repo's `Cargo.toml`:
```toml
[dependencies]
waveshare-175c-hal = { git = "https://github.com/nylonW/espemulator" }
```

Export `os_init` and `os_frame`, build for `wasm32-unknown-unknown`, and drag & drop your `.wasm` directly onto the emulator window — or run:
```bash
espemu gui --wasm target/wasm32-unknown-unknown/release-guest/my_os.wasm
```

---

<details>
<summary><strong>Hardware Specs Enforced 1:1 & Crate Architecture</strong> (click to expand)</summary>

<br/>

| Subsystem | Real Waveshare 1.75C Spec | Enforced by Emulator |
| :--- | :--- | :--- |
| **MCU** | Dual-Core Xtensa LX7 @ **240 MHz** | **4,000,000 cycles / 60 Hz frame** · Basic-block WASM cycle metering (`i32.div` = 32 cyc, hardware `f32` = 2 cyc, **software `f64` = 48–115 cyc**) |
| **Internal SRAM** | **512 KB** total | Hard linker cap (`--max-memory=524288`, 32 KB stack) + ~128 KB system, **72 KB Wi-Fi**, **42 KB BLE** |
| **Octal PSRAM** | **8 MB** @ 80 MHz OPI DDR | Full **32 KB 4-way LRU DCache** (32 B lines), **42-cycle** miss (+**18 cycles** under MSPI/QSPI DMA contention) |
| **Display** | **Chipone CO5300** 466×466 AMOLED | **80 MHz** (~37.2 MB/s ≈ 11.7 ms RGB565) vs **40 MHz** (~18.6 MB/s ≈ 23.4 ms) QSPI GDMA, async ping-pong overlap, 2-px even `CASET`/`RASET` check, **60 Hz TE scanline & real tearing** |
| **Sensors & I/O** | **CST9217** touch, **QMI8658** 3D IMU, **AXP2101** PMIC, **PCF85063** RTC, **BOOT / PWR** | 400 kHz I2C bus latencies, 3D gravity/gyro physics, luminance-aware AMOLED mW power model, host local clock |
| **Wireless** | **2.4 GHz Wi-Fi** & **BLE 5.0** | Real SRAM reservation, Core 0 ISR jitter, virtual AP scan, HTTP bridge, BLE GATT peer simulator |

```text
crates/
├── waveshare-175c-hal/  # Portable #![no_std] BoardHal trait, exact pinout, RGB565 helpers, WASM ABI
├── esp32s3-soc/         # 1:1 VirtualBoard physics (CO5300 QSPI+TE, 32KB DCache, 3D IMU, Radios, Profiler)
├── esp32s3-wasm-vm/     # Xtensa LX7 basic-block cycle rewriter + wasmtime Cranelift JIT runner
├── os-starter/          # #![no_std] demo OS (60 FPS Watchface + f64 / PSRAM / TE Tearing stress tests)
└── espemu/              # Minimalist 4× MSAA Multi-Device Studio GUI + Headless AI-Agent CLI
```

</details>

## License

MIT — see [LICENSE](LICENSE).
