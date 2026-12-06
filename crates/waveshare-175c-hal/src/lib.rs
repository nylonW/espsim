#![no_std]

//! 1:1 Hardware Abstraction Layer for the **Waveshare ESP32-S3-Touch-AMOLED-1.75C**.
//!
//! Write your `#![no_std]` Rust OS against [`BoardHal`]. The exact same OS code compiles to:
//! 1. `wasm32-unknown-unknown` — runs inside the deterministic Xtensa LX7 cycle-metered `espsim` simulator VM
//! 2. Native host (`x86_64` / `aarch64`) — runs directly in `espsim` with hardware bus physics
//! 3. Real ESP32-S3R8 hardware (`xtensa-esp32s3-none-elf`) — via [`hw_drivers::WaveshareHardwareBoard`] and `espflash`

pub mod color;
pub mod hw;
pub mod hw_drivers;
pub mod types;

#[cfg(target_arch = "wasm32")]
pub mod wasm_hal;

pub use color::*;
pub use hw::*;
pub use types::*;

/// Primary hardware interface for the Waveshare ESP32-S3-Touch-AMOLED-1.75C board.
///
/// Every method models the exact hardware behavior, latency, bandwidth, and limits
/// of the real ESP32-S3R8 + CO5300 + CST9217 + QMI8658 + AXP2101 + PCF85063 board.
pub trait BoardHal {
    // ── Display: Chipone CO5300 466×466 Circular AMOLED over QSPI ──

    /// Configure pixel format (`Rgb565` = 2 B/px, `Rgb888` = 3 B/px).
    /// Note: RGB888 (651 KB/frame) exceeds 60 FPS even at 80 MHz QSPI!
    fn display_set_colmod(&mut self, mode: ColorMode);

    /// Set AMOLED panel brightness (`0..=255`, CO5300 command `0x51` WRDISBV).
    fn display_set_brightness(&mut self, brightness: u8);

    /// Enable or disable the Tearing Effect (TE) sync signal on GPIO 13 (CO5300 `0x35`/`0x34`).
    fn display_set_te_enabled(&mut self, enabled: bool);

    /// Block until the next 60 Hz AMOLED VBlank / TE rising edge on GPIO 13.
    /// If your frame missed the 16.67 ms deadline, this waits for the *next* 60 Hz slot (dropping to 30 FPS).
    fn display_wait_te(&mut self);

    /// Send a rectangular pixel region `(x, y, w, h)` to the CO5300 GRAM over 4-bit QSPI.
    ///
    /// Hardware constraints enforced 1:1:
    /// - CO5300 requires even alignment (`x`, `y`, `w`, `h` multiples of 2). Odd values log a hardware alignment violation!
    /// - Pixels are big-endian RGB565 (`w * h * 2` bytes) or RGB888 (`w * h * 3` bytes).
    /// - `src_region`: `MemoryRegion::InternalSram` (fast DMA, zero PSRAM contention) vs `MemoryRegion::Psram` (MSPI bus contention with CPU!).
    /// - `async_dma`: if `false`, CPU blocks for the entire QSPI DMA duration; if `true`, returns immediately so CPU can render the next strip in parallel while GDMA streams over QSPI.
    #[allow(clippy::too_many_arguments)]
    fn display_flush_rect(
        &mut self,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        pixels: &[u8],
        src_region: MemoryRegion,
        async_dma: bool,
    );

    /// Wait until any in-flight asynchronous QSPI GDMA transfer completes.
    fn display_wait_dma_done(&mut self);

    /// Returns `true` if a QSPI GDMA transfer is currently active on SPI2.
    fn display_is_dma_busy(&self) -> bool;

    /// Returns the AMOLED controller's current internal scanline row (`0..466`, or `>= 466` during VBlank).
    fn display_scanline(&self) -> u16;

    // ── Touch: Hynitron CST9217 Capacitive Touch over I2C (0x5A) ──

    /// Poll the CST9217 touch controller over I2C (~180 µs at 400 kHz).
    fn touch_read(&mut self) -> TouchState;

    // ── IMU: QMI8658 6-Axis Accelerometer + Gyroscope over I2C (0x6B) ──

    /// Read accelerometer (g) and gyroscope (deg/s) over I2C.
    fn imu_read(&mut self) -> ImuSample;

    // ── PMIC: AXP2101 Power Management over I2C (0x34) ──

    /// Read battery voltage, charge percentage, VBUS presence, and estimated board power draw.
    fn pmic_read(&mut self) -> PmicStatus;

    // ── RTC: PCF85063 Real-Time Clock over I2C (0x51) ──

    /// Read current calendar date and time.
    fn rtc_read(&mut self) -> RtcDateTime;

    // ── Buttons: BOOT (GPIO 0) & PWR (AXP2101) ──

    /// Read physical side buttons.
    fn buttons_read(&mut self) -> ButtonState;

    // ── Wireless: 2.4 GHz Wi-Fi & Bluetooth 5 LE (ESP32-S3 Radio) ──

    /// Enable or disable the 2.4 GHz Wi-Fi radio.
    /// Hardware cost: reserves ~72 KB Internal SRAM and injects Core 0 Wi-Fi ISR jitter!
    fn wifi_set_enabled(&mut self, enabled: bool);

    /// Connect to a 2.4 GHz Wi-Fi network (real AP on ESP32-S3, host-bridged in emulator).
    fn wifi_connect(&mut self, ssid: &str, password: &str);

    /// Disconnect from the current Wi-Fi network without disabling the radio.
    fn wifi_disconnect(&mut self);

    /// Start an asynchronous 2.4 GHz Wi-Fi Access Point scan.
    fn wifi_scan_start(&mut self);

    /// Copy discovered Wi-Fi Access Points into `out`, returning the number of APs written.
    fn wifi_scan_results(&self, out: &mut [WifiApRecord]) -> usize;

    /// Query current Wi-Fi state, RSSI, IP, and packet counters.
    fn wifi_status(&self) -> WifiStatus;

    /// Start a non-blocking HTTP/HTTPS GET request over the active Wi-Fi connection.
    ///
    /// - In `espsim`: bridges transparently to the **host machine's real internet** on a background thread.
    /// - On real ESP32-S3: maps to `esp-idf-svc` / `reqwless` HTTP client.
    /// - Returns a non-zero `req_id` on launch, or `0` if Wi-Fi is not connected.
    fn http_get(&mut self, url: &str) -> u32;

    /// Poll an in-flight HTTP request without blocking the 60 FPS render loop.
    /// When `state == HttpState::Done`, writes up to `out_buf.len()` bytes of the response body.
    fn http_poll(&mut self, req_id: u32, out_buf: &mut [u8]) -> HttpPollResult;

    /// Enable or disable Bluetooth 5 LE.
    /// Hardware cost: reserves ~42 KB Internal SRAM and adds BLE connection-interval ISR overhead!
    fn ble_set_enabled(&mut self, enabled: bool);

    /// Start or stop BLE GATT advertising with the given device name.
    fn ble_set_advertising(&mut self, advertising: bool, name: &str);

    /// Query current BLE state, RSSI, MTU, and pending RX bytes from a paired phone/peer.
    fn ble_status(&self) -> BleStatus;

    /// Send a BLE GATT notification payload to the connected peer. Returns bytes queued.
    fn ble_notify(&mut self, data: &[u8]) -> usize;

    /// Read incoming BLE GATT write payload from the connected peer into `buf`. Returns bytes read.
    fn ble_poll_rx(&mut self, buf: &mut [u8]) -> usize;

    // ── ESP32-S3 Memory Hierarchy: 512 KB Internal SRAM + 8 MB Octal PSRAM ──

    /// Allocate a block inside the simulated 8 MB Octal PSRAM. Returns a byte offset handle or `None` on OOM.
    fn psram_alloc(&mut self, bytes: u32) -> Option<u32>;

    /// Reset/free the bump PSRAM allocator (useful when switching scenes/apps).
    fn psram_reset_heap(&mut self);

    /// Read a `u16` pixel/word from 8 MB Octal PSRAM (simulated through the 32 KB 4-way DCache + MSPI contention).
    fn psram_read_u16(&mut self, addr: u32) -> u16;

    /// Write a `u16` pixel/word to 8 MB Octal PSRAM (simulated through the 32 KB 4-way DCache + MSPI contention).
    fn psram_write_u16(&mut self, addr: u32, val: u16);

    /// Read a contiguous slice from PSRAM into an internal SRAM buffer (models sequential burst + DCache line fills).
    fn psram_read_slice(&mut self, addr: u32, dst: &mut [u8]);

    /// Write a contiguous slice from internal SRAM into PSRAM (models sequential burst + write-allocate cache lines).
    fn psram_write_slice(&mut self, addr: u32, src: &[u8]);

    /// Flush a rectangle directly from an 8 MB Octal PSRAM address to CO5300 over QSPI GDMA.
    /// Models MSPI0/1 bus contention if CPU accesses PSRAM while DMA is running.
    fn display_flush_rect_from_psram(
        &mut self,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        psram_addr: u32,
        async_dma: bool,
    );

    /// Report internal SRAM usage (static + heap + stack) for 512 KB enforcement and profiler telemetry.
    fn report_sram_usage(&mut self, bytes: u32);

    // ── Timers & Diagnostics (SYSTIMER + UART0) ──

    /// ESP32-S3 SYSTIMER timestamp in microseconds since boot (1:1 virtual hardware clock).
    fn time_us(&self) -> u64;

    /// Busy-wait / sleep for `us` microseconds of virtual ESP32-S3 time.
    fn delay_us(&mut self, us: u32);

    /// Write a log line to UART0 (GPIO 43/44).
    fn log_str(&mut self, msg: &str);

    /// Optional marker for profiler/UI: label the active OS scene or mode.
    fn set_debug_label(&mut self, label: &str);
}

/// Core trait implemented by a portable `#![no_std]` Rust OS running on this board.
pub trait WaveshareOs {
    /// Called once after cold boot (after ESP32-S3 ROM + bootloader init).
    fn init(&mut self, hal: &mut dyn BoardHal);

    /// Called continuously by the main OS event/render loop (one frame / tick iteration).
    fn tick(&mut self, hal: &mut dyn BoardHal);
}
