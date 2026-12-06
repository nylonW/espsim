//! Complete Virtual Waveshare ESP32-S3-Touch-AMOLED-1.75C Board SoC (`VirtualBoard`).
//!
//! Implements [`BoardHal`] directly so native Rust OS crates AND the cycle-metered WASM VM
//! share the exact same 1:1 hardware physics engine.

pub mod display;
pub mod http_bridge;
pub mod imu;
pub mod profiler;
pub mod psram;

use std::collections::VecDeque;

use display::Co5300Display;
use http_bridge::HostHttpBridge;
use imu::Imu3dRig;
use profiler::{CycleBreakdown, FrameMetrics, PerfReport};
use psram::OctalPsram;
use waveshare_175c_hal::hw::{
    CPU_FREQ_HZ, FRAMEBUFFER_RGB888_BYTES, FRAME_PERIOD_US, INTERNAL_SRAM_BYTES,
};
use waveshare_175c_hal::types::*;
use waveshare_175c_hal::BoardHal;

/// ESP32-S3 ROM + bootloader + FreeRTOS/HAL static Internal SRAM reservation (~128 KB).
pub const BASE_SYSTEM_SRAM_BYTES: u32 = 128 * 1024;
/// Internal SRAM consumed when ESP32-S3 2.4 GHz Wi-Fi stack is enabled (~72 KB).
pub const WIFI_SRAM_RESERVATION_BYTES: u32 = 72 * 1024;
/// Internal SRAM consumed when ESP32-S3 BLE 5.0 stack is enabled (~42 KB).
pub const BLE_SRAM_RESERVATION_BYTES: u32 = 42 * 1024;

/// 400 kHz I2C transaction latencies (microseconds) for each onboard chip.
const I2C_TOUCH_US: f64 = 185.0;
const I2C_IMU_US: f64 = 210.0;
const I2C_PMIC_US: f64 = 160.0;
const I2C_RTC_US: f64 = 140.0;

#[derive(Debug, Clone)]
pub struct SocConfig {
    pub qspi_clock_mhz: u32,
    pub dual_core_enabled: bool,
    /// Native-mode calibration multiplier (converts host CPU time to estimated 240 MHz Xtensa time).
    /// Ignored in deterministic WASM cycle-metered mode!
    pub native_slowdown_factor: f64,
    pub wifi_enabled_default: bool,
    pub ble_enabled_default: bool,
    /// When `true` (headless CI & deterministic benchmarks), PCF85063 RTC derives time strictly
    /// from `rtc_base_epoch_sec + virtual_time_us` instead of host wall clock.
    pub deterministic_rtc: bool,
    /// Controls whether guest `http_get()` calls may use the host network bridge.
    pub allow_host_http: bool,
}

impl Default for SocConfig {
    fn default() -> Self {
        Self {
            qspi_clock_mhz: 80,
            dual_core_enabled: false,
            native_slowdown_factor: 4.0,
            wifi_enabled_default: false,
            ble_enabled_default: false,
            deterministic_rtc: false,
            allow_host_http: true,
        }
    }
}

/// Virtual Wi-Fi & BLE 5.0 radio subsystem with realistic SRAM + Core 0 ISR jitter modeling.
#[derive(Debug, Clone)]
pub struct RadioSubsystem {
    pub wifi_enabled: bool,
    pub wifi_ssid: String,
    pub wifi_status: WifiStatus,
    pub wifi_connect_timer_frames: u32,
    pub wifi_scan_timer_frames: u32,
    pub wifi_scan_aps: Vec<WifiApRecord>,
    pub wifi_was_connected_before_scan: bool,

    pub ble_enabled: bool,
    pub ble_adv_name: String,
    pub ble_peer_connected: bool,
    pub ble_status: BleStatus,
    pub ble_rx_queue: VecDeque<u8>,
    pub ble_tx_log: VecDeque<String>,
}

impl Default for RadioSubsystem {
    fn default() -> Self {
        Self {
            wifi_enabled: false,
            wifi_ssid: String::new(),
            wifi_status: WifiStatus::default(),
            wifi_connect_timer_frames: 0,
            wifi_scan_timer_frames: 0,
            wifi_scan_aps: Vec::new(),
            wifi_was_connected_before_scan: false,
            ble_enabled: false,
            ble_adv_name: "Waveshare-1.75C".to_string(),
            ble_peer_connected: false,
            ble_status: BleStatus {
                state: BleState::Off,
                rssi_dbm: -52,
                mtu: 247,
                rx_pending: 0,
            },
            ble_rx_queue: VecDeque::new(),
            ble_tx_log: VecDeque::new(),
        }
    }
}

/// Complete 1:1 virtual hardware state of the Waveshare ESP32-S3-Touch-AMOLED-1.75C.
pub struct VirtualBoard {
    pub config: SocConfig,
    pub display: Co5300Display,
    pub psram: OctalPsram,
    pub imu: Imu3dRig,
    pub radio: RadioSubsystem,
    pub http_bridge: HostHttpBridge,

    // Inputs & peripherals
    pub touch: TouchState,
    pub buttons: ButtonState,
    pub battery_pct: u8,
    pub charging: bool,
    pub vbus_present: bool,
    pub rtc_base_epoch_sec: u64,
    /// Optional local timezone offset from UTC in seconds (used on Unix/Android hosts).
    pub rtc_utc_offset_sec: i32,

    // Virtual ESP32-S3 240 MHz clock & frame tracking
    pub virtual_time_us: f64,
    pub frame_index: u64,
    frame_start_us: f64,
    frame_cycles: CycleBreakdown,
    frame_i2c_us: f64,

    // Memory enforcement (512 KB Internal SRAM)
    pub os_reported_sram_bytes: u32,
    pub sram_peak_bytes: u32,
    pub sram_oom_faults: u64,

    // Diagnostics & UART0 console
    pub serial_log: VecDeque<String>,
    pub debug_label: String,
    pub history: VecDeque<FrameMetrics>,
    pub all_recorded_frames: Vec<FrameMetrics>,
    pub record_all_frames: bool,
}

impl VirtualBoard {
    pub fn new(config: SocConfig) -> Self {
        let qspi_mhz = config.qspi_clock_mhz;
        let mut board = Self {
            display: Co5300Display::new(qspi_mhz),
            psram: OctalPsram::new(),
            imu: Imu3dRig::default(),
            radio: RadioSubsystem::default(),
            http_bridge: HostHttpBridge::default(),
            touch: TouchState::default(),
            buttons: ButtonState::default(),
            battery_pct: 86,
            charging: true,
            vbus_present: true,
            rtc_base_epoch_sec: 1_796_490_000, // 2026-12-05 17:00:00 UTC
            rtc_utc_offset_sec: 0,
            virtual_time_us: 0.0,
            frame_index: 0,
            frame_start_us: 0.0,
            frame_cycles: CycleBreakdown::default(),
            frame_i2c_us: 0.0,
            os_reported_sram_bytes: 48 * 1024,
            sram_peak_bytes: BASE_SYSTEM_SRAM_BYTES + 48 * 1024,
            sram_oom_faults: 0,
            serial_log: VecDeque::with_capacity(256),
            debug_label: "Boot".to_string(),
            history: VecDeque::with_capacity(240),
            all_recorded_frames: Vec::new(),
            record_all_frames: false,
            config,
        };
        board.http_bridge.allow_host_network = board.config.allow_host_http;
        if board.config.wifi_enabled_default {
            board.wifi_set_enabled(true);
        }
        if board.config.ble_enabled_default {
            board.ble_set_enabled(true);
        }
        board
    }

    pub fn push_log(&mut self, msg: impl Into<String>) {
        if self.serial_log.len() >= 256 {
            self.serial_log.pop_front();
        }
        self.serial_log.push_back(msg.into());
    }

    /// Total simulated Internal SRAM currently occupied (System + Wi-Fi + BLE + OS).
    pub fn total_sram_used_bytes(&self) -> u32 {
        let mut used = BASE_SYSTEM_SRAM_BYTES.saturating_add(self.os_reported_sram_bytes);
        if self.radio.wifi_enabled {
            used = used.saturating_add(WIFI_SRAM_RESERVATION_BYTES);
        }
        if self.radio.ble_enabled {
            used = used.saturating_add(BLE_SRAM_RESERVATION_BYTES);
        }
        used
    }

    fn update_sram_accounting(&mut self) {
        let used = self.total_sram_used_bytes();
        if used > self.sram_peak_bytes {
            self.sram_peak_bytes = used;
        }
        if (used as usize) > INTERNAL_SRAM_BYTES {
            self.sram_oom_faults += 1;
            self.push_log(format!(
                "[HW FAULT] ESP_ERR_NO_MEM: Internal SRAM exceeded 512 KB ({} KB used)!",
                used / 1024
            ));
        }
    }

    /// Advance the virtual 240 MHz ESP32-S3 clock by `cycles`.
    #[inline]
    pub fn advance_cycles(&mut self, cycles: u64) {
        let us = (cycles as f64) / ((CPU_FREQ_HZ as f64) / 1_000_000.0); // / 240.0
        self.virtual_time_us += us;
        self.display.advance_to(self.virtual_time_us);
    }

    /// Advance the virtual clock by `us` microseconds.
    #[inline]
    pub fn advance_us(&mut self, us: f64) {
        if us > 0.0 {
            self.virtual_time_us += us;
            self.display.advance_to(self.virtual_time_us);
        }
    }

    /// Inject exact Xtensa LX7 CPU cycle breakdown measured by the deterministic WASM VM.
    pub fn commit_guest_cycles(&mut self, mut cycles: CycleBreakdown) {
        // Dual-core mode lets parallel rendering workloads run ~1.75x faster (accounting for IPC/bus)
        if self.config.dual_core_enabled {
            cycles.alu_cycles = (cycles.alu_cycles * 57) / 100;
            cycles.muldiv_cycles = (cycles.muldiv_cycles * 57) / 100;
            cycles.fpu_f32_cycles = (cycles.fpu_f32_cycles * 57) / 100;
            cycles.f64_softfloat_cycles = (cycles.f64_softfloat_cycles * 57) / 100;
            cycles.branch_cycles = (cycles.branch_cycles * 57) / 100;
        }

        let added = cycles.alu_cycles
            + cycles.muldiv_cycles
            + cycles.fpu_f32_cycles
            + cycles.f64_softfloat_cycles
            + cycles.branch_cycles
            + cycles.sram_mem_cycles;

        self.frame_cycles.alu_cycles += cycles.alu_cycles;
        self.frame_cycles.muldiv_cycles += cycles.muldiv_cycles;
        self.frame_cycles.fpu_f32_cycles += cycles.fpu_f32_cycles;
        self.frame_cycles.f64_softfloat_cycles += cycles.f64_softfloat_cycles;
        self.frame_cycles.branch_cycles += cycles.branch_cycles;
        self.frame_cycles.sram_mem_cycles += cycles.sram_mem_cycles;

        self.advance_cycles(added);
    }

    /// Mark the start of a new OS tick / frame.
    pub fn begin_frame(&mut self) {
        self.frame_start_us = self.virtual_time_us;
        self.frame_cycles = CycleBreakdown::default();
        self.frame_i2c_us = 0.0;
        self.display.reset_frame_stats();
        self.psram.reset_frame_stats();

        // Simulate realistic ESP32-S3 Wi-Fi & BLE Core 0 radio ISR overhead!
        let mut radio_isr_cycles = 0u64;
        if self.radio.wifi_enabled {
            // Wi-Fi beacon / MAC housekeeping + periodic RX interrupt spike every 15 frames
            radio_isr_cycles += 135_000;
            if self.frame_index % 15 == 7 {
                radio_isr_cycles += 260_000; // ~1.08 ms real Wi-Fi RX burst jitter!
            }
            if self.radio.wifi_scan_timer_frames > 0 {
                self.radio.wifi_scan_timer_frames -= 1;
                if self.radio.wifi_scan_timer_frames == 0 {
                    self.radio.wifi_scan_aps = default_virtual_aps();
                    if self.radio.wifi_connect_timer_frames == 0 {
                        self.radio.wifi_status.state = if self.radio.wifi_was_connected_before_scan
                        {
                            WifiState::Connected
                        } else {
                            WifiState::Idle
                        };
                    }
                    self.push_log(format!(
                        "[WIFI] Scan complete: found {} APs (Host_Bridge_WiFi ready)",
                        self.radio.wifi_scan_aps.len()
                    ));
                }
            }
            if self.radio.wifi_connect_timer_frames > 0 {
                self.radio.wifi_connect_timer_frames -= 1;
                if self.radio.wifi_connect_timer_frames == 0 {
                    self.radio.wifi_status.state = WifiState::Connected;
                    self.radio.wifi_status.rssi_dbm = -42;
                    self.radio.wifi_status.channel = 6;
                    self.radio.wifi_status.ip = [192, 168, 1, 175];
                    self.push_log(format!(
                        "[WIFI] Connected to '{}' IP 192.168.1.175 (Host Internet Bridge ACTIVE)",
                        self.radio.wifi_ssid
                    ));
                }
            }
            if self.radio.wifi_status.state == WifiState::Connected
                && self.frame_index.is_multiple_of(10)
            {
                self.radio.wifi_status.rx_packets += 1;
            }
        }
        if self.radio.ble_enabled {
            // BLE 5.0 advertising / connection-interval radio ISR
            radio_isr_cycles += 55_000;
            if self.radio.ble_peer_connected {
                self.radio.ble_status.state = BleState::Connected;
            }
            self.radio.ble_status.rx_pending =
                self.radio.ble_rx_queue.len().min(u16::MAX as usize) as u16;
        }
        if radio_isr_cycles > 0 {
            self.frame_cycles.radio_isr_cycles = radio_isr_cycles;
            self.advance_cycles(radio_isr_cycles);
        }
    }

    /// Finalize the current frame, advance IMU physics, compute power draw & record metrics.
    pub fn end_frame(&mut self) -> FrameMetrics {
        // Ensure any tiny idle tick still advances at least 100 µs so virtual time never stalls
        if self.virtual_time_us <= self.frame_start_us + 1.0 {
            self.advance_us(FRAME_PERIOD_US);
        }

        // Advance panel scanline to end of frame
        self.display.advance_to(self.virtual_time_us);

        let frame_us = (self.virtual_time_us - self.frame_start_us).max(1.0);
        let frame_ms = frame_us / 1000.0;
        let instant_fps = 1000.0 / frame_ms;

        // Step 3D IMU physics with simulated frame dt
        self.imu.step((frame_ms / 1000.0) as f32);

        self.frame_cycles.psram_stall_cycles = self.psram.frame_stall_cycles;
        self.frame_cycles.sram_mem_cycles = self
            .frame_cycles
            .sram_mem_cycles
            .saturating_add(self.psram.frame_hit_cycles);
        let total_cycles = self.frame_cycles.total();
        let cpu_time_ms = (total_cycles as f64) / 240_000.0;

        let power_mw = self.estimate_power_mw(cpu_time_ms / frame_ms.max(0.001));
        self.update_sram_accounting();

        // Clear one-shot button edges after the OS had a chance to read them
        self.buttons.boot_just_pressed = false;
        self.buttons.pwr_just_pressed = false;

        let metrics = FrameMetrics {
            frame_index: self.frame_index,
            virtual_time_ms: self.virtual_time_us / 1000.0,
            frame_time_ms: frame_ms,
            instant_fps,
            cpu_time_ms,
            qspi_dma_ms: self.display.frame_qspi_dma_us / 1000.0,
            dma_stall_ms: self.display.frame_dma_stall_us / 1000.0,
            te_wait_ms: self.display.frame_te_wait_us / 1000.0,
            i2c_ms: self.frame_i2c_us / 1000.0,
            cycles: self.frame_cycles,
            total_cycles,
            qspi_bytes: self.display.frame_qspi_bytes,
            qspi_txns: self.display.frame_qspi_txns,
            psram_hits: self.psram.frame_hits,
            psram_misses: self.psram.frame_misses,
            psram_contention_misses: self.psram.frame_contention_misses,
            tearing_events: self.display.frame_tearing_events,
            sram_used_bytes: self.total_sram_used_bytes(),
            psram_used_bytes: self.psram.bump_offset,
            power_mw,
            debug_label: self.debug_label.clone(),
        };

        self.frame_index += 1;
        if self.history.len() >= 240 {
            self.history.pop_front();
        }
        self.history.push_back(metrics.clone());
        if self.record_all_frames {
            self.all_recorded_frames.push(metrics.clone());
        }

        metrics
    }

    fn estimate_power_mw(&self, cpu_util: f64) -> u16 {
        let util = cpu_util.clamp(0.05, 1.0);
        let cpu_mw = 95.0 + util * 210.0;
        let psram_mw = if self.psram.frame_misses > 0 {
            55.0
        } else {
            20.0
        };
        let wifi_mw = if self.radio.wifi_enabled { 175.0 } else { 0.0 };
        let ble_mw = if self.radio.ble_enabled { 42.0 } else { 0.0 };
        // Real AMOLED power scales with brightness AND active lit pixel luminance!
        let amoled_mw = 16.0
            + 245.0
                * (self.display.brightness as f64 / 255.0)
                * (self.display.avg_luminance as f64);
        (cpu_mw + psram_mw + wifi_mw + ble_mw + amoled_mw).round() as u16
    }

    /// Inject a simulated BLE GATT packet from a paired smartphone into the watch's RX buffer.
    pub fn inject_ble_rx(&mut self, data: &[u8]) {
        if !self.radio.ble_enabled {
            return;
        }
        self.radio.ble_peer_connected = true;
        self.radio.ble_status.state = BleState::Connected;
        for &b in data {
            if self.radio.ble_rx_queue.len() < 1024 {
                self.radio.ble_rx_queue.push_back(b);
            }
        }
        self.radio.ble_status.rx_pending = self.radio.ble_rx_queue.len() as u16;
    }

    /// Build a complete JSON-serializable performance report for AI agents.
    pub fn build_perf_report(&self, execution_mode: &str) -> PerfReport {
        let frames = if !self.all_recorded_frames.is_empty() {
            self.all_recorded_frames.clone()
        } else {
            self.history.iter().cloned().collect()
        };
        PerfReport::build(
            execution_mode.to_string(),
            self.display.qspi_clock_mhz,
            self.radio.wifi_enabled,
            self.radio.ble_enabled,
            self.sram_peak_bytes,
            self.sram_oom_faults,
            self.psram.peak_allocated,
            self.display.alignment_violations,
            frames,
        )
    }
}

impl BoardHal for VirtualBoard {
    fn display_set_colmod(&mut self, mode: ColorMode) {
        self.display.color_mode = mode;
        self.push_log(format!("[CO5300] COLMOD set to {:?}", mode));
    }

    fn display_set_brightness(&mut self, brightness: u8) {
        self.display.brightness = brightness;
    }

    fn display_set_te_enabled(&mut self, enabled: bool) {
        self.display.te_enabled = enabled;
    }

    fn display_wait_te(&mut self) {
        self.display.advance_to(self.virtual_time_us);
        if !self.display.te_enabled {
            return;
        }
        let next_te = Co5300Display::next_te_edge_us(self.virtual_time_us);
        let wait_us = (next_te - self.virtual_time_us).max(0.0);
        self.display.frame_te_wait_us += wait_us;
        self.advance_us(wait_us);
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
        let (stall_us, _dur_us) = self.display.submit_flush(
            self.virtual_time_us,
            x,
            y,
            w,
            h,
            pixels,
            src_region,
            async_dma,
        );
        if stall_us > 0.0 {
            self.virtual_time_us += stall_us;
            self.display.advance_to(self.virtual_time_us);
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
        let bpp = self.display.color_mode.bytes_per_pixel();
        let len = (w as usize)
            .saturating_mul(h as usize)
            .saturating_mul(bpp)
            .min(FRAMEBUFFER_RGB888_BYTES);
        let start = psram_addr as usize;
        let pixels = match start.checked_add(len) {
            Some(end) if end <= self.psram.memory.len() => self.psram.memory[start..end].to_vec(),
            _ => vec![0u8; len],
        };
        self.display_flush_rect(x, y, w, h, &pixels, MemoryRegion::Psram, async_dma);
    }

    fn display_wait_dma_done(&mut self) {
        let stall = self.display.wait_dma_done(self.virtual_time_us);
        if stall > 0.0 {
            self.virtual_time_us += stall;
            self.display.advance_to(self.virtual_time_us);
        }
    }

    fn display_is_dma_busy(&self) -> bool {
        self.display.is_dma_busy(self.virtual_time_us)
    }

    fn display_scanline(&self) -> u16 {
        Co5300Display::scanline_at(self.virtual_time_us)
    }

    fn touch_read(&mut self) -> TouchState {
        self.frame_i2c_us += I2C_TOUCH_US;
        self.advance_us(I2C_TOUCH_US);
        self.touch
    }

    fn imu_read(&mut self) -> ImuSample {
        self.frame_i2c_us += I2C_IMU_US;
        self.advance_us(I2C_IMU_US);
        self.imu.sample()
    }

    fn pmic_read(&mut self) -> PmicStatus {
        self.frame_i2c_us += I2C_PMIC_US;
        self.advance_us(I2C_PMIC_US);
        let mv = 3300 + (self.battery_pct as u16) * 9;
        PmicStatus {
            battery_mv: mv,
            battery_pct: self.battery_pct,
            charging: self.charging,
            vbus_present: self.vbus_present,
            power_mw: self.estimate_power_mw(0.5),
        }
    }

    fn rtc_read(&mut self) -> RtcDateTime {
        self.frame_i2c_us += I2C_RTC_US;
        self.advance_us(I2C_RTC_US);
        if self.config.deterministic_rtc {
            let secs =
                (self.rtc_base_epoch_sec as i64) + (self.virtual_time_us / 1_000_000.0) as i64;
            epoch_to_rtc(secs, self.rtc_utc_offset_sec)
        } else {
            read_host_local_rtc(
                self.rtc_base_epoch_sec,
                self.rtc_utc_offset_sec,
                self.virtual_time_us,
            )
        }
    }

    fn buttons_read(&mut self) -> ButtonState {
        self.buttons
    }

    fn wifi_set_enabled(&mut self, enabled: bool) {
        self.radio.wifi_enabled = enabled;
        self.radio.wifi_status.state = if enabled {
            WifiState::Idle
        } else {
            WifiState::Off
        };
        if !enabled {
            self.http_bridge.cancel_all();
        }
        self.update_sram_accounting();
        self.push_log(format!(
            "[WIFI] Radio {} (SRAM reserved: {} KB)",
            if enabled { "ENABLED" } else { "DISABLED" },
            if enabled {
                WIFI_SRAM_RESERVATION_BYTES / 1024
            } else {
                0
            }
        ));
    }

    fn wifi_connect(&mut self, ssid: &str, _password: &str) {
        if !self.radio.wifi_enabled {
            self.wifi_set_enabled(true);
        }
        self.http_bridge.cancel_all();
        self.radio.wifi_ssid = ssid.to_string();
        self.radio.wifi_status.state = WifiState::Connecting;
        self.radio.wifi_connect_timer_frames = 15;
        self.push_log(format!("[WIFI] Connecting to '{}'...", ssid));
    }

    fn wifi_disconnect(&mut self) {
        self.http_bridge.cancel_all();
        self.radio.wifi_connect_timer_frames = 0;
        self.radio.wifi_was_connected_before_scan = false;
        self.radio.wifi_status.ip = [0, 0, 0, 0];
        if self.radio.wifi_enabled {
            self.radio.wifi_status.state = WifiState::Idle;
        }
        self.push_log("[WIFI] Disconnected");
    }

    fn wifi_scan_start(&mut self) {
        if !self.radio.wifi_enabled {
            self.wifi_set_enabled(true);
        }
        self.radio.wifi_was_connected_before_scan =
            self.radio.wifi_status.state == WifiState::Connected;
        self.radio.wifi_status.state = WifiState::Scanning;
        self.radio.wifi_scan_timer_frames = 10;
        self.push_log("[WIFI] Scanning 2.4 GHz channels...");
    }

    fn wifi_scan_results(&self, out: &mut [WifiApRecord]) -> usize {
        let n = self.radio.wifi_scan_aps.len().min(out.len());
        out[..n].copy_from_slice(&self.radio.wifi_scan_aps[..n]);
        n
    }

    fn wifi_status(&self) -> WifiStatus {
        self.radio.wifi_status
    }

    fn http_get(&mut self, url: &str) -> u32 {
        if self.radio.wifi_status.state != WifiState::Connected {
            self.push_log("[HTTP] Error: Wi-Fi is not connected");
            return 0;
        }
        let id = self.http_bridge.start_get(url);
        if id != 0 {
            self.radio.wifi_status.tx_packets = self.radio.wifi_status.tx_packets.saturating_add(1);
            self.push_log(format!("[HTTP] GET {} -> req #{}", url, id));
        }
        id
    }

    fn http_poll(&mut self, req_id: u32, out_buf: &mut [u8]) -> HttpPollResult {
        let res = self.http_bridge.poll(req_id, out_buf);
        if res.state == HttpState::Done {
            self.radio.wifi_status.rx_packets = self.radio.wifi_status.rx_packets.saturating_add(1);
            self.push_log(format!(
                "[HTTP] req #{} <- HTTP {} ({} B)",
                req_id, res.http_code, res.body_len
            ));
        } else if res.state == HttpState::Error {
            self.push_log(format!("[HTTP] req #{} failed", req_id));
        }
        res
    }

    fn ble_set_enabled(&mut self, enabled: bool) {
        self.radio.ble_enabled = enabled;
        self.radio.ble_status.state = if enabled {
            BleState::Idle
        } else {
            BleState::Off
        };
        if !enabled {
            self.radio.ble_peer_connected = false;
        }
        self.update_sram_accounting();
        self.push_log(format!(
            "[BLE] Radio {} (SRAM reserved: {} KB)",
            if enabled { "ENABLED" } else { "DISABLED" },
            if enabled {
                BLE_SRAM_RESERVATION_BYTES / 1024
            } else {
                0
            }
        ));
    }

    fn ble_set_advertising(&mut self, advertising: bool, name: &str) {
        if !self.radio.ble_enabled && advertising {
            self.ble_set_enabled(true);
        }
        self.radio.ble_adv_name = name.to_string();
        if self.radio.ble_enabled && !self.radio.ble_peer_connected {
            self.radio.ble_status.state = if advertising {
                BleState::Advertising
            } else {
                BleState::Idle
            };
        }
    }

    fn ble_status(&self) -> BleStatus {
        self.radio.ble_status
    }

    fn ble_notify(&mut self, data: &[u8]) -> usize {
        if !self.radio.ble_enabled || !self.radio.ble_peer_connected {
            return 0;
        }
        let text = String::from_utf8_lossy(data).to_string();
        if self.radio.ble_tx_log.len() >= 32 {
            self.radio.ble_tx_log.pop_front();
        }
        self.radio.ble_tx_log.push_back(text);
        data.len()
    }

    fn ble_poll_rx(&mut self, buf: &mut [u8]) -> usize {
        let mut n = 0;
        while n < buf.len() {
            if let Some(b) = self.radio.ble_rx_queue.pop_front() {
                buf[n] = b;
                n += 1;
            } else {
                break;
            }
        }
        self.radio.ble_status.rx_pending = self.radio.ble_rx_queue.len() as u16;
        n
    }

    fn psram_alloc(&mut self, bytes: u32) -> Option<u32> {
        let res = self.psram.alloc(bytes);
        if res.is_none() {
            self.push_log(format!(
                "[HW FAULT] PSRAM OOM allocating {} bytes (8 MB limit)!",
                bytes
            ));
        }
        res
    }

    fn psram_reset_heap(&mut self) {
        self.psram.reset_heap();
    }

    fn psram_read_u16(&mut self, addr: u32) -> u16 {
        let dma_busy = self.display.is_dma_reading_psram(self.virtual_time_us);
        let (val, cycles) = self.psram.read_u16(addr, dma_busy);
        self.advance_cycles(cycles);
        val
    }

    fn psram_write_u16(&mut self, addr: u32, val: u16) {
        let dma_busy = self.display.is_dma_reading_psram(self.virtual_time_us);
        let cycles = self.psram.write_u16(addr, val, dma_busy);
        self.advance_cycles(cycles);
    }

    fn psram_read_slice(&mut self, addr: u32, dst: &mut [u8]) {
        let dma_busy = self.display.is_dma_reading_psram(self.virtual_time_us);
        let cycles = self.psram.read_slice(addr, dst, dma_busy);
        self.advance_cycles(cycles);
    }

    fn psram_write_slice(&mut self, addr: u32, src: &[u8]) {
        let dma_busy = self.display.is_dma_reading_psram(self.virtual_time_us);
        let cycles = self.psram.write_slice(addr, src, dma_busy);
        self.advance_cycles(cycles);
    }

    fn report_sram_usage(&mut self, bytes: u32) {
        self.os_reported_sram_bytes = bytes;
        self.update_sram_accounting();
    }

    fn time_us(&self) -> u64 {
        self.virtual_time_us as u64
    }

    fn delay_us(&mut self, us: u32) {
        self.advance_us(us as f64);
    }

    fn log_str(&mut self, msg: &str) {
        self.push_log(msg.to_string());
    }

    fn set_debug_label(&mut self, label: &str) {
        self.debug_label = label.to_string();
    }
}

/// Virtual nearby 2.4 GHz networks discovered inside `espemu` (all bridge to host internet!).
fn default_virtual_aps() -> Vec<WifiApRecord> {
    let make = |name: &str, rssi_dbm: i8, channel: u8, auth_open: bool| -> WifiApRecord {
        let mut ssid = [0u8; 32];
        let b = name.as_bytes();
        let n = b.len().min(32);
        ssid[..n].copy_from_slice(&b[..n]);
        WifiApRecord {
            ssid,
            ssid_len: n as u8,
            rssi_dbm,
            channel,
            auth_open,
        }
    };
    vec![
        make("Host_Bridge_WiFi", -36, 1, true),
        make("Home_2.4G", -52, 6, false),
        make("WatchLab_IoT", -63, 11, false),
        make("Cafe_Guest", -74, 6, true),
    ]
}

/// Read the host OS's real local calendar clock for the virtual PCF85063 RTC chip.
#[cfg(windows)]
fn read_host_local_rtc(
    _fallback_epoch: u64,
    _utc_offset_sec: i32,
    _virtual_time_us: f64,
) -> RtcDateTime {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    extern "system" {
        fn GetLocalTime(lp_system_time: *mut SystemTimeWin);
    }
    let mut st = SystemTimeWin::default();
    unsafe {
        GetLocalTime(&mut st);
    }
    RtcDateTime {
        year: st.year,
        month: st.month as u8,
        day: st.day as u8,
        hour: st.hour as u8,
        minute: st.minute as u8,
        second: st.second as u8,
    }
}

/// Convert a Unix epoch timestamp + timezone offset into a Gregorian [`RtcDateTime`].
pub fn epoch_to_rtc(utc_secs: i64, utc_offset_sec: i32) -> RtcDateTime {
    let local_secs = utc_secs + (utc_offset_sec as i64);
    let days = local_secs.div_euclid(86_400);
    let tod = local_secs.rem_euclid(86_400) as u64;

    // Civil date from Unix days (Howard Hinnant's proleptic Gregorian algorithm)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = (y + if m <= 2 { 1 } else { 0 }) as u16;

    RtcDateTime {
        year,
        month: m as u8,
        day: d as u8,
        hour: (tod / 3600) as u8,
        minute: ((tod % 3600) / 60) as u8,
        second: (tod % 60) as u8,
    }
}

#[cfg(not(windows))]
fn read_host_local_rtc(
    fallback_epoch: u64,
    utc_offset_sec: i32,
    virtual_time_us: f64,
) -> RtcDateTime {
    let utc_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_else(|_| (fallback_epoch as i64) + (virtual_time_us / 1_000_000.0) as i64);
    epoch_to_rtc(utc_secs, utc_offset_sec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use waveshare_175c_hal::hw::FRAMEBUFFER_RGB565_BYTES;

    #[test]
    fn qspi_80mhz_vs_40mhz_transfer_physics() {
        let d80 = Co5300Display::new(80);
        let d40 = Co5300Display::new(40);
        let t80_ms = d80.transfer_duration_us(FRAMEBUFFER_RGB565_BYTES) / 1000.0;
        let t40_ms = d40.transfer_duration_us(FRAMEBUFFER_RGB565_BYTES) / 1000.0;
        // 80 MHz (~37.2 MB/s) fits inside 16.67 ms 60 Hz budget (~11.7 ms)
        assert!(
            t80_ms > 10.5 && t80_ms < 13.0,
            "unexpected 80MHz time: {t80_ms}"
        );
        // 40 MHz (~18.6 MB/s) exceeds 16.67 ms budget (~23.4 ms -> cannot hit 60 FPS full-screen)
        assert!(
            t40_ms > 22.0 && t40_ms < 25.0,
            "unexpected 40MHz time: {t40_ms}"
        );
    }

    #[test]
    fn co5300_detects_odd_alignment_violations() {
        let mut board = VirtualBoard::new(SocConfig::default());
        let buf = [0u8; 8];
        // Even bounds -> 0 violations
        board.display_flush_rect(0, 0, 2, 2, &buf, MemoryRegion::InternalSram, false);
        assert_eq!(board.display.alignment_violations, 0);
        // Odd x -> violation recorded
        board.display_flush_rect(1, 0, 2, 2, &buf, MemoryRegion::InternalSram, false);
        assert_eq!(board.display.alignment_violations, 1);
    }

    #[test]
    fn psram_32kb_dcache_row_major_beats_strided_thrash() {
        let mut psram = OctalPsram::new();
        // Sequential row-major access: 16 u16 pixels per 32-byte line -> ~93.75% hit rate
        for i in 0..1024u32 {
            psram.write_u16(i * 2, i as u16, false);
        }
        let seq_hit_rate = psram.frame_hits as f64 / (psram.frame_hits + psram.frame_misses) as f64;
        assert!(
            seq_hit_rate > 0.90,
            "expected >90% sequential hit rate, got {seq_hit_rate}"
        );

        // Strided 932-byte access (column-major on 466px wide RGB565): thrashes every line!
        psram.reset_frame_stats();
        psram.flush_cache();
        for i in 0..1024u32 {
            psram.write_u16(i * 932, i as u16, false);
        }
        let thrash_hit_rate =
            psram.frame_hits as f64 / (psram.frame_hits + psram.frame_misses) as f64;
        assert!(
            thrash_hit_rate < 0.10,
            "expected <10% strided hit rate, got {thrash_hit_rate}"
        );
    }

    #[test]
    fn wifi_and_ble_reserve_internal_sram() {
        let mut board = VirtualBoard::new(SocConfig::default());
        let base = board.total_sram_used_bytes();
        board.wifi_set_enabled(true);
        assert_eq!(
            board.total_sram_used_bytes(),
            base + WIFI_SRAM_RESERVATION_BYTES
        );
        board.ble_set_enabled(true);
        assert_eq!(
            board.total_sram_used_bytes(),
            base + WIFI_SRAM_RESERVATION_BYTES + BLE_SRAM_RESERVATION_BYTES
        );
    }

    #[test]
    fn imu_3d_gravity_projection() {
        let mut rig = Imu3dRig::default();
        let flat = rig.sample();
        assert!((flat.az - 1.0).abs() < 1e-4);
        assert!(flat.ax.abs() < 1e-4 && flat.ay.abs() < 1e-4);

        rig.pitch_deg = 90.0;
        let tilted = rig.sample();
        assert!((tilted.ay - 1.0).abs() < 1e-4);
        assert!(tilted.az.abs() < 1e-4);
    }

    #[test]
    fn imu_external_hardware_sensor_override() {
        let mut rig = Imu3dRig::default();
        assert!(!rig.is_external_active());

        // Simulate Android phone tilted 45 deg right and 30 deg forward with live gyro
        let ext = ImuSample {
            ax: -std::f32::consts::FRAC_1_SQRT_2,
            ay: 0.3535,
            az: 0.6124,
            gx: 12.5,
            gy: -8.0,
            gz: 42.0,
            temp_c: 29.5,
        };
        rig.set_external_sample(ext);
        assert!(rig.is_external_active());
        assert!((rig.roll_deg - 45.0).abs() < 0.5);
        assert!((rig.pitch_deg - 30.0).abs() < 0.5);

        let sampled = rig.sample();
        assert!((sampled.ax - ext.ax).abs() < 1e-4);
        assert!((sampled.ay - ext.ay).abs() < 1e-4);
        assert!((sampled.az - ext.az).abs() < 1e-4);
        assert!((sampled.gz - 42.0).abs() < 1e-4);

        // Clearing returns cleanly to virtual 3D rig
        rig.clear_external_sample();
        assert!(!rig.is_external_active());
        rig.reset_flat();
        assert!((rig.sample().az - 1.0).abs() < 1e-4);
    }

    #[test]
    fn display_scanout_and_tears_invariant_to_advance_granularity() {
        let run = |qspi_mhz: u32, start_us: f64, y: u16, step_us: f64| -> (Vec<u8>, u32) {
            let mut disp = Co5300Display::new(qspi_mhz);
            let pixels = vec![0xFFu8; 466 * 64 * 2];
            disp.submit_flush(
                start_us,
                0,
                y,
                466,
                64,
                &pixels,
                MemoryRegion::InternalSram,
                true,
            );
            let mut t = start_us;
            while t < 16_000.0 {
                t = (t + step_us).min(16_000.0);
                disp.advance_to(t);
            }
            (disp.presented_rgba, disp.frame_tearing_events)
        };

        // Case 1: 40 MHz DMA starts ahead of scanline (y=18, scan=15) -> scanline overtakes DMA!
        let (px_10, tears_10) = run(40, 500.0, 18, 10.0);
        let (px_250, tears_250) = run(40, 500.0, 18, 250.0);
        let (px_big, tears_big) = run(40, 500.0, 18, 15_500.0);
        assert_eq!(px_10, px_250, "40MHz 10us vs 250us scanout diverged");
        assert_eq!(px_10, px_big, "40MHz 10us vs single-step scanout diverged");
        assert_eq!(tears_10, tears_250);
        assert_eq!(tears_10, tears_big);
        assert!(tears_10 > 0, "expected 40MHz scanline overtake tear");

        // Case 2: 80 MHz DMA starts behind scanline (y=20, scan=30) -> DMA overtakes scanline!
        let (px2_10, tears2_10) = run(80, 1_000.0, 20, 10.0);
        let (px2_250, tears2_250) = run(80, 1_000.0, 20, 250.0);
        assert_eq!(px2_10, px2_250, "80MHz 10us vs 250us scanout diverged");
        assert_eq!(tears2_10, tears2_250);
        assert!(tears2_10 > 0, "expected 80MHz DMA overtake tear");
    }

    #[test]
    fn rtc_civil_calendar_leap_day_and_timezone() {
        // 2024-02-29 23:30:00 UTC -> 1709249400
        let utc = epoch_to_rtc(1_709_249_400, 0);
        assert_eq!(
            (utc.year, utc.month, utc.day, utc.hour, utc.minute, utc.second),
            (2024, 2, 29, 23, 30, 0)
        );
        // +1h crosses midnight into 2024-03-01 00:30:00
        let cet = epoch_to_rtc(1_709_249_400, 3600);
        assert_eq!(
            (cet.year, cet.month, cet.day, cet.hour, cet.minute, cet.second),
            (2024, 3, 1, 0, 30, 0)
        );
    }

    #[test]
    fn psram_unaligned_u16_touches_two_cache_lines() {
        let mut psram = OctalPsram::new();
        // Address 31 straddles line 0 (bytes 0..32) and line 1 (bytes 32..64)
        let _ = psram.write_u16(31, 0xABCD, false);
        assert_eq!(psram.frame_misses, 2);
        let (val, _) = psram.read_u16(31, false);
        assert_eq!(val, 0xABCD);
        assert_eq!(psram.frame_hits, 2);
    }
}
