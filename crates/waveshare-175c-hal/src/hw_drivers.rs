//! Real-hardware `#![no_std]` register drivers & [`BoardHal`] adapter for the physical
//! **Waveshare ESP32-S3-Touch-AMOLED-1.75C** board.
//!
//! Implement the three tiny bus traits ([`QspiBus`], [`I2cBus`], [`PlatformClock`]) using
//! `esp-hal` (bare-metal `xtensa-esp32s3-none-elf`) or `esp-idf-hal`, wrap them in
//! [`WaveshareHardwareBoard`], and run the **exact same `#![no_std]` OS** you developed
//! in `espsim` directly on real silicon — flashing a `.elf` / `.bin` via `espflash`.

use crate::hw::{
    co5300_cmd, i2c_addr, CO5300_ALIGNMENT, CO5300_COLUMN_OFFSET, DISPLAY_HEIGHT, DISPLAY_WIDTH,
};
use crate::types::*;
use crate::BoardHal;

/// Chipone CO5300 QSPI init opcodes & window helper.
pub mod co5300 {
    pub use crate::hw::co5300_cmd::*;
    pub const CMD_WRCTRLD: u8 = 0x53;
    pub const CMD_SET_SPI_MODE: u8 = 0xC4;
    pub const CMD_CMD_SET: u8 = 0xFE;

    /// CO5300 4-bit QSPI opcode for single-line command + params (`0x02`, 24-bit `0x00_cmd_00`).
    pub const QSPI_OPCODE_CMD: u8 = 0x02;
    /// CO5300 4-bit QSPI opcode for 4-lane pixel data burst (`0x32`, 24-bit `0x00_2C_00`).
    pub const QSPI_OPCODE_PIXEL_4BIT: u8 = 0x32;

    /// Encode a CO5300 4-byte `CASET` / `RASET` window `[start_hi, start_lo, end_hi, end_lo]`.
    #[inline]
    pub const fn encode_window(start: u16, end: u16) -> [u8; 4] {
        [
            (start >> 8) as u8,
            (start & 0xFF) as u8,
            (end >> 8) as u8,
            (end & 0xFF) as u8,
        ]
    }
}

/// Low-level 4-bit QSPI bus connected to the Chipone CO5300 AMOLED panel (SPI2 on ESP32-S3).
pub trait QspiBus {
    /// Send a CO5300 command over 1-bit command phase (`opcode = 0x02`, `addr = (cmd as u32) << 8`) + `params`.
    fn write_cmd(&mut self, cmd: u8, params: &[u8]);

    /// Stream pixel bytes to CO5300 GRAM (`opcode = 0x32`, `addr = 0x002C00`, 4-bit data phase).
    fn write_pixels(&mut self, pixels: &[u8], async_dma: bool);

    /// Block until any in-flight QSPI GDMA transfer completes.
    fn wait_dma_done(&mut self);

    /// Return `true` if a QSPI GDMA transfer is currently running.
    fn is_dma_busy(&self) -> bool;

    /// Read the CO5300 Tearing Effect (TE) GPIO pin (GPIO 13 on Waveshare 1.75C).
    fn te_pin_high(&self) -> bool;

    /// Drive the CO5300 hardware reset pin (`LCD_RST`, GPIO 39).
    fn set_reset(&mut self, high: bool);
}

/// Hardware I2C bus error returned by [`I2cBus`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum I2cError {
    Nack,
    BusError,
    Timeout,
}

/// Low-level 400 kHz I2C0 bus shared by CST9217, QMI8658, AXP2101, and PCF85063.
pub trait I2cBus {
    fn write(&mut self, addr: u8, data: &[u8]) -> Result<(), I2cError>;
    fn write_read(&mut self, addr: u8, tx: &[u8], rx: &mut [u8]) -> Result<(), I2cError>;
}

/// ESP32-S3 SYSTIMER, physical buttons (GPIO 0 / PWR), and UART0 logging hooks.
pub trait PlatformClock {
    fn time_us(&self) -> u64;
    fn delay_us(&mut self, us: u32);
    fn boot_pressed(&self) -> bool;
    fn pwr_pressed(&self) -> bool;
    fn log_str(&mut self, msg: &str);
}

/// Real-hardware [`BoardHal`] implementation for the physical Waveshare ESP32-S3-Touch-AMOLED-1.75C.
pub struct WaveshareHardwareBoard<Q: QspiBus, I: I2cBus, C: PlatformClock> {
    pub qspi: Q,
    pub i2c: I,
    pub clock: C,
    te_enabled: bool,
    prev_boot: bool,
    prev_pwr: bool,
}

impl<Q: QspiBus, I: I2cBus, C: PlatformClock> WaveshareHardwareBoard<Q, I, C> {
    pub fn new(qspi: Q, i2c: I, clock: C) -> Self {
        Self {
            qspi,
            i2c,
            clock,
            te_enabled: true,
            prev_boot: false,
            prev_pwr: false,
        }
    }

    /// Execute the official Waveshare CO5300 AMOLED + QMI8658 power-on initialization sequence.
    pub fn init_hardware(&mut self) {
        // 1. Hardware reset CO5300 panel
        self.qspi.set_reset(false);
        self.clock.delay_us(20_000);
        self.qspi.set_reset(true);
        self.clock.delay_us(150_000);

        // 2. CO5300 initialization sequence (Waveshare 1.75C 466x466 QSPI)
        self.qspi.write_cmd(co5300::CMD_CMD_SET, &[0x00]);
        self.qspi.write_cmd(co5300::CMD_SET_SPI_MODE, &[0x80]); // Enable QSPI RAM write
        self.qspi
            .write_cmd(co5300_cmd::COLMOD, &[ColorMode::Rgb565 as u8]);
        self.qspi.write_cmd(co5300_cmd::TEON, &[0x00]); // VBlank TE on GPIO 13
        self.qspi.write_cmd(co5300::CMD_WRCTRLD, &[0x20]);
        self.qspi.write_cmd(co5300_cmd::WRDISBV, &[0xE0]);
        self.qspi.write_cmd(co5300_cmd::SLPOUT, &[]);
        self.clock.delay_us(120_000);
        self.qspi.write_cmd(co5300_cmd::DISPON, &[]);

        // 3. Configure QMI8658 IMU (±4g @ 250 Hz, ±512 dps @ 250 Hz, little-endian + auto-inc)
        // CTRL1 bit 6 (ADDR_AI = 1) enables address auto-increment; bit 5 (BE = 0) keeps little-endian
        // matching `decode_qmi8658_sample`'s `i16::from_le_bytes`.
        let _ = self.i2c.write(i2c_addr::QMI8658_IMU, &[0x02, 0x40]); // CTRL1: auto-inc, LE
        let _ = self.i2c.write(i2c_addr::QMI8658_IMU, &[0x03, 0x15]); // CTRL2: Acc ±4g, 250 Hz
        let _ = self.i2c.write(i2c_addr::QMI8658_IMU, &[0x04, 0x55]); // CTRL3: Gyro ±512 dps, 250 Hz
        let _ = self.i2c.write(i2c_addr::QMI8658_IMU, &[0x08, 0x03]); // CTRL7: Enable Acc + Gyro
    }
}

/// Decode a 15-byte Hynitron CST9217 touch read packet into [`TouchState`].
pub fn decode_cst9217_packet(buf: &[u8; 15], mirror_xy: bool) -> TouchState {
    let mut state = TouchState::default();
    let count = (buf[5] & 0x0F).min(2);
    state.count = count;

    for i in 0..(count as usize) {
        let base = if i == 0 { 0 } else { 7 };
        let id = buf[base] >> 4;
        let event = buf[base] & 0x0F;
        let raw_x =
            (((buf[base + 1] as u16) << 4) | ((buf[base + 3] as u16) >> 4)).min(DISPLAY_WIDTH - 1);
        let raw_y = (((buf[base + 2] as u16) << 4) | ((buf[base + 3] as u16) & 0x0F))
            .min(DISPLAY_HEIGHT - 1);
        let (x, y) = if mirror_xy {
            (DISPLAY_WIDTH - 1 - raw_x, DISPLAY_HEIGHT - 1 - raw_y)
        } else {
            (raw_x, raw_y)
        };
        state.points[i] = TouchPoint {
            active: event == 0x06 || event == 0x00,
            id,
            x,
            y,
        };
    }
    state
}

/// Decode 12 bytes read from QMI8658 registers `0x35..=0x40` (AX/AY/AZ + GX/GY/GZ, ±4g / ±512 dps).
pub fn decode_qmi8658_sample(raw: &[u8; 12]) -> ImuSample {
    let i16_at = |idx: usize| i16::from_le_bytes([raw[idx], raw[idx + 1]]) as f32;
    const ACC_SCALE_4G: f32 = 4.0 / 32768.0;
    const GYRO_SCALE_512: f32 = 512.0 / 32768.0;
    ImuSample {
        ax: i16_at(0) * ACC_SCALE_4G,
        ay: i16_at(2) * ACC_SCALE_4G,
        az: i16_at(4) * ACC_SCALE_4G,
        gx: i16_at(6) * GYRO_SCALE_512,
        gy: i16_at(8) * GYRO_SCALE_512,
        gz: i16_at(10) * GYRO_SCALE_512,
        temp_c: 30.0,
    }
}

/// Decode 7 BCD registers (`0x04..=0x0A`) from the NXP PCF85063 RTC.
pub fn decode_pcf85063_regs(regs: &[u8; 7]) -> RtcDateTime {
    let bcd = |v: u8| ((v >> 4) * 10) + (v & 0x0F);
    RtcDateTime {
        second: bcd(regs[0] & 0x7F),
        minute: bcd(regs[1] & 0x7F),
        hour: bcd(regs[2] & 0x3F),
        day: bcd(regs[3] & 0x3F),
        month: bcd(regs[5] & 0x1F),
        year: 2000 + bcd(regs[6]) as u16,
    }
}

impl<Q: QspiBus, I: I2cBus, C: PlatformClock> BoardHal for WaveshareHardwareBoard<Q, I, C> {
    fn display_set_colmod(&mut self, mode: ColorMode) {
        self.qspi.wait_dma_done();
        self.qspi.write_cmd(co5300_cmd::COLMOD, &[mode as u8]);
    }

    fn display_set_brightness(&mut self, brightness: u8) {
        self.qspi.wait_dma_done();
        self.qspi.write_cmd(co5300_cmd::WRDISBV, &[brightness]);
    }

    fn display_set_te_enabled(&mut self, enabled: bool) {
        self.te_enabled = enabled;
        self.qspi.wait_dma_done();
        if enabled {
            self.qspi.write_cmd(co5300_cmd::TEON, &[0x00]);
        } else {
            self.qspi.write_cmd(co5300_cmd::TEOFF, &[]);
        }
    }

    fn display_wait_te(&mut self) {
        if !self.te_enabled {
            return;
        }
        // Wait for TE falling edge (if already high) then rising edge, bounded to 20 ms
        let start = self.clock.time_us();
        while self.qspi.te_pin_high() && self.clock.time_us().wrapping_sub(start) < 20_000 {}
        while !self.qspi.te_pin_high() && self.clock.time_us().wrapping_sub(start) < 20_000 {}
    }

    fn display_flush_rect(
        &mut self,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        pixels: &[u8],
        _src_region: MemoryRegion,
        async_dma: bool,
    ) {
        if w == 0 || h == 0 {
            return;
        }
        // Enforce CO5300 2-pixel alignment on real silicon
        let x0 = x & !(CO5300_ALIGNMENT - 1);
        let y0 = y & !(CO5300_ALIGNMENT - 1);
        let x1 = (x0 + w - 1).min(DISPLAY_WIDTH - 1);
        let y1 = (y0 + h - 1).min(DISPLAY_HEIGHT - 1);

        self.qspi.wait_dma_done();
        let caset = co5300::encode_window(x0 + CO5300_COLUMN_OFFSET, x1 + CO5300_COLUMN_OFFSET);
        let raset = co5300::encode_window(y0, y1);
        self.qspi.write_cmd(co5300_cmd::CASET, &caset);
        self.qspi.write_cmd(co5300_cmd::RASET, &raset);
        self.qspi.write_pixels(pixels, async_dma);
    }

    fn display_wait_dma_done(&mut self) {
        self.qspi.wait_dma_done();
    }

    fn display_is_dma_busy(&self) -> bool {
        self.qspi.is_dma_busy()
    }

    fn display_scanline(&self) -> u16 {
        if self.qspi.te_pin_high() {
            DISPLAY_HEIGHT
        } else {
            0
        }
    }

    fn touch_read(&mut self) -> TouchState {
        let mut buf = [0u8; 15];
        if self
            .i2c
            .write_read(i2c_addr::CST9217_TOUCH, &[0xD0, 0x00], &mut buf)
            .is_ok()
        {
            let _ = self.i2c.write(i2c_addr::CST9217_TOUCH, &[0xD0, 0x00, 0xAB]);
            decode_cst9217_packet(&buf, true)
        } else {
            TouchState::default()
        }
    }

    fn imu_read(&mut self) -> ImuSample {
        let mut raw = [0u8; 12];
        if self
            .i2c
            .write_read(i2c_addr::QMI8658_IMU, &[0x35], &mut raw)
            .is_ok()
        {
            decode_qmi8658_sample(&raw)
        } else {
            ImuSample::default()
        }
    }

    fn pmic_read(&mut self) -> PmicStatus {
        let mut status = PmicStatus::default();
        let mut vbat = [0u8; 2];
        if self
            .i2c
            .write_read(i2c_addr::AXP2101_PMIC, &[0x34], &mut vbat)
            .is_ok()
        {
            status.battery_mv = (((vbat[0] as u16) & 0x3F) << 8) | (vbat[1] as u16);
        }
        let mut pct = [0u8; 1];
        if self
            .i2c
            .write_read(i2c_addr::AXP2101_PMIC, &[0xA4], &mut pct)
            .is_ok()
        {
            status.battery_pct = pct[0].min(100);
        }
        let mut pwr_stat = [0u8; 2];
        if self
            .i2c
            .write_read(i2c_addr::AXP2101_PMIC, &[0x00], &mut pwr_stat)
            .is_ok()
        {
            status.vbus_present = (pwr_stat[0] & 0x20) != 0;
            status.charging = ((pwr_stat[1] >> 5) & 0x03) == 0x01;
        }
        status
    }

    fn rtc_read(&mut self) -> RtcDateTime {
        let mut regs = [0u8; 7];
        if self
            .i2c
            .write_read(i2c_addr::PCF85063_RTC, &[0x04], &mut regs)
            .is_ok()
        {
            decode_pcf85063_regs(&regs)
        } else {
            RtcDateTime::default()
        }
    }

    fn buttons_read(&mut self) -> ButtonState {
        let boot = self.clock.boot_pressed();
        let pwr = self.clock.pwr_pressed();
        let st = ButtonState {
            boot_pressed: boot,
            pwr_pressed: pwr,
            boot_just_pressed: boot && !self.prev_boot,
            pwr_just_pressed: pwr && !self.prev_pwr,
        };
        self.prev_boot = boot;
        self.prev_pwr = pwr;
        st
    }

    fn wifi_set_enabled(&mut self, _enabled: bool) {}
    fn wifi_connect(&mut self, _ssid: &str, _password: &str) {}
    fn wifi_disconnect(&mut self) {}
    fn wifi_scan_start(&mut self) {}
    fn wifi_scan_results(&self, _out: &mut [WifiApRecord]) -> usize {
        0
    }
    fn wifi_status(&self) -> WifiStatus {
        WifiStatus::default()
    }
    fn http_get(&mut self, _url: &str) -> u32 {
        0
    }
    fn http_poll(&mut self, _req_id: u32, _out_buf: &mut [u8]) -> HttpPollResult {
        HttpPollResult::default()
    }

    fn ble_set_enabled(&mut self, _enabled: bool) {}
    fn ble_set_advertising(&mut self, _advertising: bool, _name: &str) {}
    fn ble_status(&self) -> BleStatus {
        BleStatus::default()
    }
    fn ble_notify(&mut self, _data: &[u8]) -> usize {
        0
    }
    fn ble_poll_rx(&mut self, _buf: &mut [u8]) -> usize {
        0
    }

    fn psram_alloc(&mut self, _bytes: u32) -> Option<u32> {
        None
    }
    fn psram_reset_heap(&mut self) {}
    fn psram_read_u16(&mut self, _addr: u32) -> u16 {
        0
    }
    fn psram_write_u16(&mut self, _addr: u32, _val: u16) {}
    fn psram_read_slice(&mut self, _addr: u32, _dst: &mut [u8]) {}
    fn psram_write_slice(&mut self, _addr: u32, _src: &[u8]) {}
    fn display_flush_rect_from_psram(
        &mut self,
        _x: u16,
        _y: u16,
        _w: u16,
        _h: u16,
        _psram_addr: u32,
        _async_dma: bool,
    ) {
    }
    fn report_sram_usage(&mut self, _bytes: u32) {}

    fn time_us(&self) -> u64 {
        self.clock.time_us()
    }

    fn delay_us(&mut self, us: u32) {
        self.clock.delay_us(us);
    }

    fn log_str(&mut self, msg: &str) {
        self.clock.log_str(msg);
    }

    fn set_debug_label(&mut self, _label: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn co5300_window_includes_col_offset() {
        let caset = co5300::encode_window(CO5300_COLUMN_OFFSET, 465 + CO5300_COLUMN_OFFSET);
        assert_eq!(caset, [0x00, 6, 0x01, 0xD7]); // 6..=471
    }

    #[test]
    fn pcf85063_bcd_decodes_real_time() {
        // 2026-12-06 23:19:45
        let regs = [0x45, 0x19, 0x23, 0x06, 0x00, 0x12, 0x26];
        let dt = decode_pcf85063_regs(&regs);
        assert_eq!(dt.year, 2026);
        assert_eq!(dt.month, 12);
        assert_eq!(dt.day, 6);
        assert_eq!(dt.hour, 23);
        assert_eq!(dt.minute, 19);
        assert_eq!(dt.second, 45);
    }

    #[test]
    fn qmi8658_decodes_one_g_on_z() {
        // +1.0 g in ±4g range = 8192 = 0x2000
        let raw = [0, 0, 0, 0, 0x00, 0x20, 0, 0, 0, 0, 0, 0];
        let s = decode_qmi8658_sample(&raw);
        assert!((s.az - 1.0).abs() < 0.001);
        assert!(s.ax.abs() < 0.001);
    }
}
