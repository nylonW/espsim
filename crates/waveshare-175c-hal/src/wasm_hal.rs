//! `#![no_std]` WebAssembly guest bridge for [`BoardHal`].
//!
//! When your Rust OS compiles to `wasm32-unknown-unknown`, [`WasmBoardHal`] forwards
//! hardware calls to the deterministic cycle-metered ESP32-S3 SoC host.

use crate::types::*;
use crate::BoardHal;

#[link(wasm_import_module = "env")]
extern "C" {
    fn esp_display_set_colmod(mode: u32);
    fn esp_display_set_brightness(brightness: u32);
    fn esp_display_set_te_enabled(enabled: u32);
    fn esp_display_wait_te();
    fn esp_display_flush_rect(
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        ptr: u32,
        len: u32,
        src_region: u32,
        async_dma: u32,
    );
    fn esp_display_flush_rect_from_psram(
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        psram_addr: u32,
        async_dma: u32,
    );
    fn esp_display_wait_dma_done();
    fn esp_display_is_dma_busy() -> u32;
    fn esp_display_scanline() -> u32;

    fn esp_touch_read(out_ptr: u32);
    fn esp_imu_read(out_ptr: u32);
    fn esp_pmic_read(out_ptr: u32);
    fn esp_rtc_read(out_ptr: u32);
    fn esp_buttons_read(out_ptr: u32);

    fn esp_wifi_set_enabled(enabled: u32);
    fn esp_wifi_connect(ssid_ptr: u32, ssid_len: u32, pass_ptr: u32, pass_len: u32);
    fn esp_wifi_disconnect();
    fn esp_wifi_scan_start();
    fn esp_wifi_scan_results(out_ptr: u32, max_count: u32) -> u32;
    fn esp_wifi_status(out_ptr: u32);
    fn esp_http_get(url_ptr: u32, url_len: u32) -> u32;
    fn esp_http_poll(req_id: u32, buf_ptr: u32, buf_len: u32, res_ptr: u32);
    fn esp_ble_set_enabled(enabled: u32);
    fn esp_ble_set_advertising(advertising: u32, name_ptr: u32, name_len: u32);
    fn esp_ble_status(out_ptr: u32);
    fn esp_ble_notify(ptr: u32, len: u32) -> u32;
    fn esp_ble_poll_rx(ptr: u32, len: u32) -> u32;

    fn esp_psram_alloc(bytes: u32) -> i32;
    fn esp_psram_reset_heap();
    fn esp_psram_read_u16(addr: u32) -> u32;
    fn esp_psram_write_u16(addr: u32, val: u32);
    fn esp_psram_read_slice(addr: u32, dst_ptr: u32, len: u32);
    fn esp_psram_write_slice(addr: u32, src_ptr: u32, len: u32);
    fn esp_report_sram_usage(bytes: u32);

    fn esp_time_us() -> u64;
    fn esp_delay_us(us: u32);
    fn esp_log_str(ptr: u32, len: u32);
    fn esp_set_debug_label(ptr: u32, len: u32);
}

/// Zero-sized `BoardHal` backed by the emulator's WASM host ABI.
#[derive(Default)]
pub struct WasmBoardHal;

impl BoardHal for WasmBoardHal {
    fn display_set_colmod(&mut self, mode: ColorMode) {
        unsafe { esp_display_set_colmod(mode as u32) }
    }

    fn display_set_brightness(&mut self, brightness: u8) {
        unsafe { esp_display_set_brightness(brightness as u32) }
    }

    fn display_set_te_enabled(&mut self, enabled: bool) {
        unsafe { esp_display_set_te_enabled(enabled as u32) }
    }

    fn display_wait_te(&mut self) {
        unsafe { esp_display_wait_te() }
    }

    fn display_flush_rect(
        &mut self,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        pixels: &[u8],
        src_region: MemoryRegion,
        async_dma: bool,
    ) {
        unsafe {
            esp_display_flush_rect(
                x as u32,
                y as u32,
                w as u32,
                h as u32,
                pixels.as_ptr() as u32,
                pixels.len() as u32,
                src_region as u32,
                async_dma as u32,
            );
        }
    }

    fn display_flush_rect_from_psram(
        &mut self,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        psram_addr: u32,
        async_dma: bool,
    ) {
        unsafe {
            esp_display_flush_rect_from_psram(
                x as u32,
                y as u32,
                w as u32,
                h as u32,
                psram_addr,
                async_dma as u32,
            );
        }
    }

    fn display_wait_dma_done(&mut self) {
        unsafe { esp_display_wait_dma_done() }
    }

    fn display_is_dma_busy(&self) -> bool {
        unsafe { esp_display_is_dma_busy() != 0 }
    }

    fn display_scanline(&self) -> u16 {
        unsafe { esp_display_scanline() as u16 }
    }

    fn touch_read(&mut self) -> TouchState {
        let mut out = TouchState::default();
        unsafe { esp_touch_read(&mut out as *mut TouchState as u32) };
        out
    }

    fn imu_read(&mut self) -> ImuSample {
        let mut out = ImuSample::default();
        unsafe { esp_imu_read(&mut out as *mut ImuSample as u32) };
        out
    }

    fn pmic_read(&mut self) -> PmicStatus {
        let mut out = PmicStatus::default();
        unsafe { esp_pmic_read(&mut out as *mut PmicStatus as u32) };
        out
    }

    fn rtc_read(&mut self) -> RtcDateTime {
        let mut out = RtcDateTime::default();
        unsafe { esp_rtc_read(&mut out as *mut RtcDateTime as u32) };
        out
    }

    fn buttons_read(&mut self) -> ButtonState {
        let mut out = ButtonState::default();
        unsafe { esp_buttons_read(&mut out as *mut ButtonState as u32) };
        out
    }

    fn wifi_set_enabled(&mut self, enabled: bool) {
        unsafe { esp_wifi_set_enabled(enabled as u32) }
    }

    fn wifi_connect(&mut self, ssid: &str, password: &str) {
        unsafe {
            esp_wifi_connect(
                ssid.as_ptr() as u32,
                ssid.len() as u32,
                password.as_ptr() as u32,
                password.len() as u32,
            )
        }
    }

    fn wifi_disconnect(&mut self) {
        unsafe { esp_wifi_disconnect() }
    }

    fn wifi_scan_start(&mut self) {
        unsafe { esp_wifi_scan_start() }
    }

    fn wifi_scan_results(&self, out: &mut [WifiApRecord]) -> usize {
        unsafe { esp_wifi_scan_results(out.as_mut_ptr() as u32, out.len() as u32) as usize }
    }

    fn wifi_status(&self) -> WifiStatus {
        let mut out = WifiStatus::default();
        unsafe { esp_wifi_status(&mut out as *mut WifiStatus as u32) };
        out
    }

    fn http_get(&mut self, url: &str) -> u32 {
        unsafe { esp_http_get(url.as_ptr() as u32, url.len() as u32) }
    }

    fn http_poll(&mut self, req_id: u32, out_buf: &mut [u8]) -> HttpPollResult {
        let mut res = HttpPollResult::default();
        unsafe {
            esp_http_poll(
                req_id,
                out_buf.as_mut_ptr() as u32,
                out_buf.len() as u32,
                &mut res as *mut HttpPollResult as u32,
            );
        }
        res
    }

    fn ble_set_enabled(&mut self, enabled: bool) {
        unsafe { esp_ble_set_enabled(enabled as u32) }
    }

    fn ble_set_advertising(&mut self, advertising: bool, name: &str) {
        unsafe {
            esp_ble_set_advertising(advertising as u32, name.as_ptr() as u32, name.len() as u32)
        }
    }

    fn ble_status(&self) -> BleStatus {
        let mut out = BleStatus::default();
        unsafe { esp_ble_status(&mut out as *mut BleStatus as u32) };
        out
    }

    fn ble_notify(&mut self, data: &[u8]) -> usize {
        unsafe { esp_ble_notify(data.as_ptr() as u32, data.len() as u32) as usize }
    }

    fn ble_poll_rx(&mut self, buf: &mut [u8]) -> usize {
        unsafe { esp_ble_poll_rx(buf.as_mut_ptr() as u32, buf.len() as u32) as usize }
    }

    fn psram_alloc(&mut self, bytes: u32) -> Option<u32> {
        let res = unsafe { esp_psram_alloc(bytes) };
        if res < 0 {
            None
        } else {
            Some(res as u32)
        }
    }

    fn psram_reset_heap(&mut self) {
        unsafe { esp_psram_reset_heap() }
    }

    fn psram_read_u16(&mut self, addr: u32) -> u16 {
        unsafe { esp_psram_read_u16(addr) as u16 }
    }

    fn psram_write_u16(&mut self, addr: u32, val: u16) {
        unsafe { esp_psram_write_u16(addr, val as u32) }
    }

    fn psram_read_slice(&mut self, addr: u32, dst: &mut [u8]) {
        unsafe { esp_psram_read_slice(addr, dst.as_mut_ptr() as u32, dst.len() as u32) }
    }

    fn psram_write_slice(&mut self, addr: u32, src: &[u8]) {
        unsafe { esp_psram_write_slice(addr, src.as_ptr() as u32, src.len() as u32) }
    }

    fn report_sram_usage(&mut self, bytes: u32) {
        unsafe { esp_report_sram_usage(bytes) }
    }

    fn time_us(&self) -> u64 {
        unsafe { esp_time_us() }
    }

    fn delay_us(&mut self, us: u32) {
        unsafe { esp_delay_us(us) }
    }

    fn log_str(&mut self, msg: &str) {
        unsafe { esp_log_str(msg.as_ptr() as u32, msg.len() as u32) }
    }

    fn set_debug_label(&mut self, label: &str) {
        unsafe { esp_set_debug_label(label.as_ptr() as u32, label.len() as u32) }
    }
}
