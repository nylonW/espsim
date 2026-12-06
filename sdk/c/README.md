# C / C++ / LVGL SDK for `espsim`

Run existing **C, C++, LVGL, or SquareLine Studio** UIs directly inside `espsim` with real CO5300 QSPI bandwidth, 60 Hz TE scanline tearing, CST9217 touch, QMI8658 3D IMU, and Xtensa LX7 cycle metering.

## How It Works

1. Include [`esp_hal.h`](esp_hal.h) and implement two exported C entry points:
   - `ESP_EXPORT(os_init) void os_init(void)` — initialize display (`ESP_COLOR_MODE_RGB565`), TE sync, and your UI / LVGL.
   - `ESP_EXPORT(os_frame) void os_frame(void)` — called once per frame; call `esp_display_wait_te()`, run `lv_timer_handler()` or your renderer, flush strips via `esp_display_flush_rect(...)`, and finish with `esp_display_wait_dma_done()`.
2. For LVGL 8 / 9:
   - Set `#define LV_COLOR_DEPTH 16` and `#define LV_COLOR_16_SWAP 1` (CO5300 expects Big-Endian RGB565!).
   - Hook `LV_TICK_CUSTOM` to `(uint32_t)(esp_time_us() / 1000ULL)` so LVGL stays deterministically locked to the virtual ESP32-S3 clock.
   - Register a `rounder_cb` that keeps `x1`/`y1` even and `x2`/`y2` odd (CO5300 2-pixel alignment requirement).
3. Compile to freestanding `wasm32` (zero WASI imports) using [`zig cc`](https://ziglang.org/) or `clang --target=wasm32`:

```bash
zig cc -target wasm32-freestanding -O2 -nostdlib \
  -ffunction-sections -fdata-sections \
  -Isdk/c -isystem sdk/c/sysroot_inc \
  -Wl,--no-entry -Wl,--gc-sections \
  -Wl,--export=os_init -Wl,--export=os_frame \
  -Wl,-z,stack-size=32768 \
  sdk/c/libc_stubs.c main.c [your_lvgl_sources.c...] \
  -o my_lvgl_app.wasm
```

4. Drag & drop `my_lvgl_app.wasm` straight onto the `espsim` window, or run headlessly:

```bash
espsim run --wasm my_lvgl_app.wasm --frames 120 --screenshot-dir out/ --report out/perf.json
```
