//! Exact hardware constants, pinout, memory map, and register opcodes for
//! the **Waveshare ESP32-S3-Touch-AMOLED-1.75C** (ESP32-S3R8 + CO5300 + CST9217).

/// Dual-core Xtensa LX7 maximum clock frequency (240 MHz).
pub const CPU_FREQ_HZ: u64 = 240_000_000;
/// Number of Xtensa LX7 CPU cores on ESP32-S3R8.
pub const CPU_CORES: u32 = 2;
/// Cycles available per core inside a single 60 Hz frame (16.6667 ms).
pub const CYCLES_PER_60HZ_FRAME: u64 = CPU_FREQ_HZ / 60; // 4,000,000 cycles

/// Total internal SRAM on ESP32-S3R8 (512 KB).
pub const INTERNAL_SRAM_BYTES: usize = 512 * 1024;
/// Usable internal SRAM available to OS after ROM/bootloader/DMA descriptors (~384 KB).
pub const USABLE_SRAM_BYTES: usize = 384 * 1024;
/// External Octal PSRAM on ESP32-S3R8 (8 MB @ 80 MHz OPI DDR).
pub const PSRAM_BYTES: usize = 8 * 1024 * 1024;
/// External QSPI NOR Flash (16 MB).
pub const FLASH_BYTES: usize = 16 * 1024 * 1024;

/// ESP32-S3 L1 Data Cache size (32 KB, 4-way set-associative, 32-byte lines).
pub const DCACHE_BYTES: usize = 32 * 1024;
pub const DCACHE_LINE_BYTES: usize = 32;
pub const DCACHE_WAYS: usize = 4;

/// Circular 1.75" AMOLED panel dimensions (Chipone CO5300).
pub const DISPLAY_WIDTH: u16 = 466;
pub const DISPLAY_HEIGHT: u16 = 466;
pub const DISPLAY_RADIUS: u16 = 233;
pub const DISPLAY_PIXELS: usize = (DISPLAY_WIDTH as usize) * (DISPLAY_HEIGHT as usize); // 217,156
pub const FRAMEBUFFER_RGB565_BYTES: usize = DISPLAY_PIXELS * 2; // 434,312 bytes
pub const FRAMEBUFFER_RGB888_BYTES: usize = DISPLAY_PIXELS * 3; // 651,468 bytes

/// Native AMOLED refresh rate (60.0 Hz).
pub const DISPLAY_REFRESH_HZ: f64 = 60.0;
pub const FRAME_PERIOD_US: f64 = 1_000_000.0 / DISPLAY_REFRESH_HZ; // 16,666.67 us
pub const VBLANK_PERIOD_US: f64 = 1_266.67; // ~1.27 ms VBlank / TE pulse window
pub const ACTIVE_SCAN_US: f64 = FRAME_PERIOD_US - VBLANK_PERIOD_US; // ~15.40 ms active row scan

/// CO5300 hardware constraint: CASET/RASET start/end coordinates & sizes must be even (multiples of 2).
pub const CO5300_ALIGNMENT: u16 = 2;
/// Standard CO5300 column offset for 466×466 circular AMOLED panels.
pub const CO5300_COLUMN_OFFSET: u16 = 6;

/// Waveshare ESP32-S3-Touch-AMOLED-1.75C official BSP GPIO pinout.
///
/// Note: The non-C **1.75** variant uses different reset/audio pins (`LCD_RST = 39`,
/// `TOUCH_RST = 40`, `I2S_MCLK = 42`) and includes an SDMMC slot + TCA9554 + PCF85063.
pub mod pins {
    // CO5300 QSPI Display (1.75C BSP)
    pub const LCD_CS: u8 = 12;
    pub const LCD_SCK: u8 = 38;
    pub const LCD_D0: u8 = 4;
    pub const LCD_D1: u8 = 5;
    pub const LCD_D2: u8 = 6;
    pub const LCD_D3: u8 = 7;
    pub const LCD_RST: u8 = 1;
    pub const LCD_TE: u8 = 13;

    // Shared System I2C Bus (Touch, PMIC, IMU, Audio)
    pub const I2C_SCL: u8 = 14;
    pub const I2C_SDA: u8 = 15;

    // CST9217 Touch Control (1.75C BSP)
    pub const TOUCH_INT: u8 = 11;
    pub const TOUCH_RST: u8 = 2;

    // Hardware Buttons
    pub const BTN_BOOT: u8 = 0;

    // I2S Audio (ES8311 DAC + ES7210 ADC + NS4150B Amp, 1.75C BSP)
    pub const I2S_MCLK: u8 = 16;
    pub const I2S_SCLK: u8 = 9;
    pub const I2S_LCLK: u8 = 45;
    pub const I2S_DOUT: u8 = 8;
    pub const I2S_DSIN: u8 = 10;
    pub const PA_EN: u8 = 46;

    // UART0 & Expansion Header
    pub const UART0_TX: u8 = 43;
    pub const UART0_RX: u8 = 44;
    pub const EXT_GPIO17: u8 = 17;
    pub const EXT_GPIO18: u8 = 18;
}

/// 7-bit I2C addresses on the Waveshare 1.75C shared I2C bus (400 kHz).
pub mod i2c_addr {
    pub const CST9217_TOUCH: u8 = 0x5A;
    pub const AXP2101_PMIC: u8 = 0x34;
    pub const QMI8658_IMU: u8 = 0x6B;
    pub const PCF85063_RTC: u8 = 0x51;
    pub const TCA9554_EXPANDER: u8 = 0x20;
    pub const ES8311_DAC: u8 = 0x18;
    pub const ES7210_ADC: u8 = 0x40;
}

/// Chipone CO5300 MIPI-DCS / QSPI command opcodes.
pub mod co5300_cmd {
    pub const SWRESET: u8 = 0x01;
    pub const SLPIN: u8 = 0x10;
    pub const SLPOUT: u8 = 0x11;
    pub const DISPOFF: u8 = 0x28;
    pub const DISPON: u8 = 0x29;
    pub const CASET: u8 = 0x2A;
    pub const RASET: u8 = 0x2B;
    pub const RAMWR: u8 = 0x2C;
    pub const RAMWR_QUAD: u8 = 0x32;
    pub const TEOFF: u8 = 0x34;
    pub const TEON: u8 = 0x35;
    pub const COLMOD: u8 = 0x3A;
    pub const WRDISBV: u8 = 0x51;
}
