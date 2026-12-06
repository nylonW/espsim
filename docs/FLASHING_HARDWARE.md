# Flashing Your OS to Real Waveshare ESP32-S3-Touch-AMOLED-1.75C Hardware

Because your `#![no_std]` Rust OS talks exclusively to `waveshare_175c_hal::BoardHal`, you can develop & profile at 60 FPS inside `espsim` and then compile the **exact same OS crate** to an ESP32-S3 `.elf` / `.bin` image and flash it over USB-C.

## 1. Install the Xtensa ESP32-S3 Rust Toolchain (Once)

```bash
cargo install espup espflash
espup install
# Follow the printed instruction to export the `esp` toolchain environment
```

## 2. Wire `WaveshareHardwareBoard` in Your Firmware Entry Crate

`waveshare-175c-hal::hw_drivers` already ships the register-level drivers for:
- **Chipone CO5300** (4-bit QSPI init, `+6` column offset `CASET`/`RASET`, TE sync, brightness)
- **Hynitron CST9217** (`I2C 0x5A` 2-point touch decoder)
- **QMI8658** (`I2C 0x6B` 6-axis IMU init & decoder)
- **AXP2101** (`I2C 0x34` PMIC battery/VBUS reader)
- **PCF85063** (`I2C 0x51` RTC BCD clock reader)

In your firmware crate (for example `watch-os-firmware` depending on `watch-os`, `waveshare-175c-hal`, and `esp-hal`), implement the three bus traits (`QspiBus` over `SPI2` @ 80 MHz, `I2cBus` over `I2C0` @ 400 kHz, and `PlatformClock` over `SYSTIMER` + `GPIO 0`) using the exact pin constants from `waveshare_175c_hal::hw`:

| Signal | GPIO | Constant in `waveshare_175c_hal::hw::pins` |
| :--- | :--- | :--- |
| `LCD_CS` / `SCK` | 12 / 38 | `LCD_CS`, `LCD_SCK` |
| `LCD_D0..3` | 4, 5, 6, 7 | `LCD_D0..LCD_D3` |
| `LCD_RST` / `TE` | 39 / 13 | `LCD_RST`, `LCD_TE` |
| `I2C_SDA` / `SCL` | 15 / 14 | `I2C_SDA`, `I2C_SCL` |
| `BOOT` Button | 0 | `BTN_BOOT` |

```rust
let mut board = waveshare_175c_hal::hw_drivers::WaveshareHardwareBoard::new(qspi, i2c, clock);
board.init_hardware();

let mut os = my_watch_os::MyOs::new();
os.init(&mut board);
loop {
    os.tick(&mut board);
}
```

## 3. Build `.elf` / `.bin` & Flash Over USB-C

```bash
# Flash directly to the watch over USB-C and open UART0 serial monitor:
cargo +esp espflash flash --release --monitor

# Or export a standalone `.bin` image for sharing / web flashers:
espflash save-image --chip esp32s3 target/xtensa-esp32s3-none-elf/release/my-watch-os my_watch_os.bin
```
