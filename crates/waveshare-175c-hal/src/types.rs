//! Hardware data types shared across the HAL, emulator SoC, and guest OS.

/// Display pixel format configured via CO5300 `COLMOD` (0x3A).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ColorMode {
    /// 16-bit RGB565 (2 bytes/pixel, 434,312 bytes full screen). Required for 60 FPS!
    Rgb565 = 0x55,
    /// 24-bit RGB888 (3 bytes/pixel, 651,468 bytes full screen). Exceeds 60 FPS QSPI bandwidth!
    Rgb888 = 0x77,
}

impl ColorMode {
    #[inline]
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            ColorMode::Rgb565 => 2,
            ColorMode::Rgb888 => 3,
        }
    }
}

/// ESP32-S3R8 physical memory tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MemoryRegion {
    /// 512 KB Internal SRAM (fast, zero cache miss, dedicated DMA path).
    InternalSram = 0,
    /// 8 MB External Octal PSRAM @ 80 MHz (goes through 32 KB DCache + shares MSPI bus with DMA).
    Psram = 1,
}

/// Single capacitive touch contact from the Hynitron CST9217.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(C)]
pub struct TouchPoint {
    pub active: bool,
    pub id: u8,
    pub x: u16,
    pub y: u16,
}

/// CST9217 supports up to 2 simultaneous touch points.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(C)]
pub struct TouchState {
    pub count: u8,
    pub points: [TouchPoint; 2],
}

impl TouchState {
    #[inline]
    pub const fn primary(&self) -> Option<TouchPoint> {
        if self.count > 0 && self.points[0].active {
            Some(self.points[0])
        } else {
            None
        }
    }
}

/// QMI8658 6-axis IMU reading (accelerometer in g, gyroscope in deg/s).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[repr(C)]
pub struct ImuSample {
    pub ax: f32,
    pub ay: f32,
    pub az: f32,
    pub gx: f32,
    pub gy: f32,
    pub gz: f32,
    pub temp_c: f32,
}

/// AXP2101 Power Management IC telemetry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(C)]
pub struct PmicStatus {
    pub battery_mv: u16,
    pub battery_pct: u8,
    pub charging: bool,
    pub vbus_present: bool,
    /// Estimated real-time board power draw in milliwatts (ESP32-S3 + PSRAM + AMOLED).
    pub power_mw: u16,
}

/// PCF85063 Real-Time Clock calendar time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct RtcDateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl Default for RtcDateTime {
    fn default() -> Self {
        Self {
            year: 2026,
            month: 12,
            day: 5,
            hour: 12,
            minute: 0,
            second: 0,
        }
    }
}

/// Onboard physical buttons (BOOT = GPIO 0, PWR = AXP2101).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(C)]
pub struct ButtonState {
    pub boot_pressed: bool,
    pub pwr_pressed: bool,
    pub boot_just_pressed: bool,
    pub pwr_just_pressed: bool,
}

/// ESP32-S3 2.4 GHz Wi-Fi state (note: enabling Wi-Fi reserves ~72 KB Internal SRAM
/// and injects realistic Core 0 radio ISR overhead + power draw!).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum WifiState {
    #[default]
    Off = 0,
    Idle = 1,
    Scanning = 2,
    Connecting = 3,
    Connected = 4,
}

/// ESP32-S3 Wi-Fi status snapshot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(C)]
pub struct WifiStatus {
    pub state: WifiState,
    pub rssi_dbm: i8,
    pub channel: u8,
    pub ip: [u8; 4],
    pub tx_packets: u32,
    pub rx_packets: u32,
}

/// Discovered 2.4 GHz Wi-Fi Access Point from `BoardHal::wifi_scan_results`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(C)]
pub struct WifiApRecord {
    pub ssid: [u8; 32],
    pub ssid_len: u8,
    pub rssi_dbm: i8,
    pub channel: u8,
    /// `true` = Open network (no password), `false` = WPA2/WPA3 secured.
    pub auth_open: bool,
}

impl WifiApRecord {
    #[inline]
    pub fn ssid_bytes(&self) -> &[u8] {
        let n = (self.ssid_len as usize).min(32);
        &self.ssid[..n]
    }
}

/// Async non-blocking HTTP request state (never stalls the 60 FPS UI loop!).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum HttpState {
    #[default]
    Idle = 0,
    Pending = 1,
    Done = 2,
    Error = 3,
}

/// Result returned by `BoardHal::http_poll`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(C)]
pub struct HttpPollResult {
    pub state: HttpState,
    pub http_code: u16,
    pub body_len: u32,
}

/// ESP32-S3 Bluetooth 5 LE state (enabling BLE reserves ~42 KB Internal SRAM
/// and adds periodic BLE radio event overhead!).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum BleState {
    #[default]
    Off = 0,
    Idle = 1,
    Advertising = 2,
    Connected = 3,
}

/// ESP32-S3 BLE 5.0 status snapshot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(C)]
pub struct BleStatus {
    pub state: BleState,
    pub rssi_dbm: i8,
    pub mtu: u16,
    pub rx_pending: u16,
}
