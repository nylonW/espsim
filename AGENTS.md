# AGENTS.md — Developing & Optimizing a 60 FPS OS on Waveshare ESP32-S3-Touch-AMOLED-1.75C

This repository (`espsim`) provides a **1:1 hardware-constrained HAL-level simulator & SDK** for the **Waveshare ESP32-S3-Touch-AMOLED-1.75C** so AI coding agents and developers can write `#![no_std]` Rust or C/LVGL firmware and deterministically verify 60 FPS performance before flashing real hardware.

## Real Hardware Limits Enforced by `espsim`
- **MCU**: Dual-core Xtensa LX7 @ **240 MHz** (**4,000,000 cycles/core per 16.67 ms 60 Hz frame**)
- **No `f64` FPU**: Single-precision `f32` is hardware-accelerated (~2 cyc), but **`f64` runs in software (48–115 cycles/op)** and is explicitly flagged in the profiler!
- **Internal SRAM**: **512 KB total** (hard linker cap via `.cargo/config.toml`; ~128 KB system + 72 KB if Wi-Fi enabled + 42 KB if BLE enabled).
- **Octal PSRAM**: **8 MB @ 80 MHz OPI DDR** accessed through a simulated **32 KB 4-way set-associative DCache (32-byte lines)**. Cache misses cost **42 cycles** (+18 extra cycles if QSPI DMA simultaneously reads from PSRAM).
- **Display**: **Chipone CO5300** 466×466 circular AMOLED over **4-bit QSPI** (`80 MHz` ≈ 37.2 MB/s ≈ 11.7 ms full RGB565 frame; `40 MHz` ≈ 18.6 MB/s ≈ 23.4 ms -> impossible to hit 60 FPS full-screen!).
- **CO5300 Quirks**:
  - `x`, `y`, `w`, `h` passed to `display_flush_rect` **MUST be even (multiples of 2)**.
  - Native scanline sweeps top-to-bottom at 60 Hz; flushing without `display_wait_te()` causes real horizontal **screen tearing**.
- **Peripherals**: CST9217 touch (`I2C 0x5A`), QMI8658 6-axis 3D IMU (`I2C 0x6B`), AXP2101 PMIC (`I2C 0x34`), PCF85063 RTC (`I2C 0x51`), BOOT (`GPIO 0`), PWR, Wi-Fi 2.4 GHz, BLE 5.0.

## Agent Closed-Loop Workflow (Build -> Simulate -> Inspect -> Optimize)

1. **Edit the `#![no_std]` OS** in `crates/os-starter/src/` (or add your own OS crate depending only on `waveshare-175c-hal`, or C/LVGL using `sdk/c/esp_hal.h`, exporting `os_init` + `os_frame`).
2. **Build the deterministic WASM guest**:
   ```bash
   cargo build -p os-starter --target wasm32-unknown-unknown --profile release-guest
   ```
3. **Run headless simulation with screenshots, JSON perf report, and 60 FPS CI assertions**:
   ```bash
   cargo run --release -p espsim -- run \
     --wasm target/wasm32-unknown-unknown/release-guest/os_starter.wasm \
     --frames 60 \
     --scenario scenarios/boot_60fps.json \
     --screenshot-dir out/screenshots \
     --report out/perf_report.json \
     --assert-min-fps 58.0 \
     --assert-max-tears 0
   ```
4. **Inspect `out/perf_report.json`** — check `summary.avg_fps`, `avg_cycles_per_frame`, `bus.psram_cache_hit_rate`, `memory`, and `bottlenecks[]`!
5. **Inspect `out/screenshots/*.png`** visually to verify rendering, circular bezel clipping, and zero tearing.

## Proven 60 FPS Optimization Checklist for This Board
- Use `ColorMode::Rgb565` (never `Rgb888` for 60 FPS).
- Use **double-buffered Internal SRAM strip buffers** (e.g. `2 × 466 × 32 × 2 = 59.6 KB`) with `async_dma = true` so CPU rendering overlaps QSPI DMA!
- Clip every strip horizontally with `waveshare_175c_hal::color::circle_row_span_even(y)` to skip the 21.5% invisible corners.
- Keep **zero `f64`** in hot loops; prefer fixed-point integers or `f32`, and avoid `/` or `%` per pixel.
- Poll RTC & PMIC at 1–2 Hz instead of every frame (each 400 kHz I2C read costs ~150–210 µs).
- If storing assets/framebuffers in 8 MB PSRAM, always iterate **row-major** to keep 32 KB DCache hit rate > 93%.
- Call `hal.display_wait_te()` at frame start with `TEON` enabled and finish all strips inside **16.67 ms**.
