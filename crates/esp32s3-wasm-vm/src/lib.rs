//! `wasmtime` Cranelift JIT runner wired to [`esp32s3_soc::VirtualBoard`].
//!
//! Executes any `#![no_std]` Rust/C OS compiled for `wasm32-unknown-unknown` with:
//! - Deterministic basic-block Xtensa LX7 @ 240 MHz cycle metering
//! - Real-time mid-frame cycle harvesting on every HAL call (so `time_us`, DMA, and TE scanlines stay 100% locked!)
//! - Hard 512 KB Internal SRAM enforcement via Wasmtime `StoreLimits` + 8 MB Octal PSRAM 32 KB DCache
//! - Per-frame Wasmtime fuel limits to prevent runaway guest infinite loops from freezing the host
//! - Safe, explicit little-endian ABI serialization (no uninitialized Rust struct padding reads)

pub mod instrument;

use std::path::Path;

use esp32s3_soc::profiler::{CycleBreakdown, FrameMetrics};
use esp32s3_soc::VirtualBoard;
use instrument::{
    instrument_wasm_with_xtensa_cycles, GLOBAL_ALU, GLOBAL_BRANCH, GLOBAL_F64SOFT, GLOBAL_FPU32,
    GLOBAL_MEM, GLOBAL_MULDIV,
};
use wasmtime::{
    Caller, Config, Engine, Global, Instance, Linker, Memory, Module, Store, StoreLimits,
    StoreLimitsBuilder, TypedFunc,
};
use waveshare_175c_hal::hw::{FRAMEBUFFER_RGB888_BYTES, INTERNAL_SRAM_BYTES, PSRAM_BYTES};
use waveshare_175c_hal::types::{
    BleStatus, ButtonState, ColorMode, HttpPollResult, ImuSample, MemoryRegion, PmicStatus,
    RtcDateTime, TouchState, WifiApRecord, WifiStatus,
};
use waveshare_175c_hal::BoardHal;

/// Maximum input WASM binary size accepted (16 MiB).
pub const MAX_WASM_MODULE_BYTES: usize = 16 * 1024 * 1024;
/// Generous Wasmtime fuel budget per `os_init()` call (prevents infinite loops at boot).
const INIT_FUEL_BUDGET: u64 = 120_000_000;
/// Generous Wasmtime fuel budget per `os_frame()` call (allows heavy stress scenes while stopping hangs).
const FRAME_FUEL_BUDGET: u64 = 60_000_000;
/// Maximum single guest-to-host string/log/URL slice length.
const MAX_CONTROL_STR_BYTES: usize = 4096;
/// Maximum single BLE RX/TX chunk size.
const MAX_BLE_CHUNK_BYTES: usize = 1024;
/// Maximum single HTTP response buffer read into guest memory.
const MAX_HTTP_BODY_BYTES: usize = 32 * 1024;

struct HostState {
    board: VirtualBoard,
    limits: StoreLimits,
    // Cached handles to the 6 injected cycle globals & guest memory for fast mid-frame sync
    g_alu: Option<Global>,
    g_muldiv: Option<Global>,
    g_fpu32: Option<Global>,
    g_f64soft: Option<Global>,
    g_branch: Option<Global>,
    g_mem: Option<Global>,
    memory: Option<Memory>,
}

/// Runs a compiled `.wasm` Rust OS deterministically on top of [`VirtualBoard`].
pub struct WasmGuestRunner {
    store: Store<HostState>,
    _instance: Instance,
    os_init: TypedFunc<(), ()>,
    os_frame: TypedFunc<(), ()>,
    initialized: bool,
}

impl WasmGuestRunner {
    pub fn from_file(path: &Path, board: VirtualBoard) -> Result<Self, String> {
        let meta = std::fs::metadata(path)
            .map_err(|e| format!("Failed to stat WASM file '{}': {e}", path.display()))?;
        if meta.len() as usize > MAX_WASM_MODULE_BYTES {
            return Err(format!(
                "WASM file '{}' exceeds {} MiB limit",
                path.display(),
                MAX_WASM_MODULE_BYTES / (1024 * 1024)
            ));
        }
        let raw = std::fs::read(path)
            .map_err(|e| format!("Failed to read WASM file '{}': {e}", path.display()))?;
        Self::from_bytes(&raw, board)
    }

    pub fn from_bytes(raw_wasm: &[u8], board: VirtualBoard) -> Result<Self, String> {
        if raw_wasm.len() > MAX_WASM_MODULE_BYTES {
            return Err(format!(
                "WASM module size ({} B) exceeds {} MiB limit",
                raw_wasm.len(),
                MAX_WASM_MODULE_BYTES / (1024 * 1024)
            ));
        }

        let instrumented = instrument_wasm_with_xtensa_cycles(raw_wasm)?;

        let mut config = Config::new();
        config.cranelift_opt_level(wasmtime::OptLevel::Speed);
        config.consume_fuel(true);
        let engine = Engine::new(&config).map_err(|e| format!("Wasmtime engine error: {e}"))?;
        let module =
            Module::new(&engine, &instrumented).map_err(|e| format!("WASM compile error: {e}"))?;

        let mut linker: Linker<HostState> = Linker::new(&engine);
        Self::register_hal_imports(&mut linker)?;

        // Enforce the real ESP32-S3 512 KB Internal SRAM cap on guest linear memory!
        let limits = StoreLimitsBuilder::new()
            .memory_size(INTERNAL_SRAM_BYTES)
            .memories(1)
            .tables(4)
            .table_elements(2048)
            .instances(1)
            .build();

        let mut store = Store::new(
            &engine,
            HostState {
                board,
                limits,
                g_alu: None,
                g_muldiv: None,
                g_fpu32: None,
                g_f64soft: None,
                g_branch: None,
                g_mem: None,
                memory: None,
            },
        );
        store.limiter(|st| &mut st.limits);
        store
            .set_fuel(INIT_FUEL_BUDGET)
            .map_err(|e| format!("WASM fuel setup error: {e}"))?;

        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(|e| format!("WASM instantiate error: {e}"))?;

        let memory = instance.get_memory(&mut store, "memory");
        let g_alu = instance.get_global(&mut store, GLOBAL_ALU);
        let g_muldiv = instance.get_global(&mut store, GLOBAL_MULDIV);
        let g_fpu32 = instance.get_global(&mut store, GLOBAL_FPU32);
        let g_f64soft = instance.get_global(&mut store, GLOBAL_F64SOFT);
        let g_branch = instance.get_global(&mut store, GLOBAL_BRANCH);
        let g_mem = instance.get_global(&mut store, GLOBAL_MEM);

        if let Some(mem) = memory {
            let sram_bytes = mem.data_size(&store) as u32;
            store.data_mut().board.report_sram_usage(sram_bytes);
        }

        {
            let st = store.data_mut();
            st.memory = memory;
            st.g_alu = g_alu;
            st.g_muldiv = g_muldiv;
            st.g_fpu32 = g_fpu32;
            st.g_f64soft = g_f64soft;
            st.g_branch = g_branch;
            st.g_mem = g_mem;
        }

        let os_init = instance
            .get_typed_func::<(), ()>(&mut store, "os_init")
            .map_err(|e| format!("WASM guest must export `pub extern \"C\" fn os_init()`: {e}"))?;
        let os_frame = instance
            .get_typed_func::<(), ()>(&mut store, "os_frame")
            .map_err(|e| format!("WASM guest must export `pub extern \"C\" fn os_frame()`: {e}"))?;

        Ok(Self {
            store,
            _instance: instance,
            os_init,
            os_frame,
            initialized: false,
        })
    }

    pub fn board(&self) -> &VirtualBoard {
        &self.store.data().board
    }

    pub fn board_mut(&mut self) -> &mut VirtualBoard {
        &mut self.store.data_mut().board
    }

    /// Cold-boot the guest OS (`os_init`).
    pub fn init(&mut self) -> Result<(), String> {
        if self.initialized {
            return Ok(());
        }
        self.store
            .set_fuel(INIT_FUEL_BUDGET)
            .map_err(|e| format!("WASM fuel reset error: {e}"))?;
        self.os_init
            .call(&mut self.store, ())
            .map_err(|e| format!("WASM os_init trapped: {e}"))?;
        harvest_cycles_store(&mut self.store);
        self.initialized = true;
        Ok(())
    }

    /// Run exactly one deterministic simulated OS frame (`os_frame`) and return its telemetry.
    pub fn step_frame(&mut self) -> Result<FrameMetrics, String> {
        if !self.initialized {
            self.init()?;
        }
        self.store
            .set_fuel(FRAME_FUEL_BUDGET)
            .map_err(|e| format!("WASM fuel reset error: {e}"))?;
        self.store.data_mut().board.begin_frame();
        self.os_frame
            .call(&mut self.store, ())
            .map_err(|e| format!("WASM os_frame trapped: {e}"))?;
        harvest_cycles_store(&mut self.store);

        // Update reported Internal SRAM from live WASM linear memory size
        if let Some(mem) = self.store.data().memory {
            let sram_bytes = mem.data_size(&self.store) as u32;
            self.store.data_mut().board.report_sram_usage(sram_bytes);
        }

        Ok(self.store.data_mut().board.end_frame())
    }

    fn register_hal_imports(linker: &mut Linker<HostState>) -> Result<(), String> {
        let wrap = |r: Result<&mut Linker<HostState>, wasmtime::Error>| {
            r.map(|_| ()).map_err(|e| format!("Linker error: {e}"))
        };

        wrap(linker.func_wrap(
            "env",
            "esp_display_set_colmod",
            |mut caller: Caller<'_, HostState>, mode: u32| {
                harvest_cycles_caller(&mut caller);
                let cm = if mode == ColorMode::Rgb888 as u32 {
                    ColorMode::Rgb888
                } else {
                    ColorMode::Rgb565
                };
                caller.data_mut().board.display_set_colmod(cm);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_display_set_brightness",
            |mut caller: Caller<'_, HostState>, br: u32| {
                harvest_cycles_caller(&mut caller);
                caller.data_mut().board.display_set_brightness(br as u8);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_display_set_te_enabled",
            |mut caller: Caller<'_, HostState>, en: u32| {
                harvest_cycles_caller(&mut caller);
                caller.data_mut().board.display_set_te_enabled(en != 0);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_display_wait_te",
            |mut caller: Caller<'_, HostState>| {
                harvest_cycles_caller(&mut caller);
                caller.data_mut().board.display_wait_te();
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_display_flush_rect",
            |mut caller: Caller<'_, HostState>,
             x: u32,
             y: u32,
             w: u32,
             h: u32,
             ptr: u32,
             len: u32,
             src_region: u32,
             async_dma: u32| {
                harvest_cycles_caller(&mut caller);
                let Some(bytes) =
                    read_guest_bytes_checked(&mut caller, ptr, len, FRAMEBUFFER_RGB888_BYTES)
                else {
                    return;
                };
                let region = if src_region == MemoryRegion::Psram as u32 {
                    MemoryRegion::Psram
                } else {
                    MemoryRegion::InternalSram
                };
                caller.data_mut().board.display_flush_rect(
                    x as u16,
                    y as u16,
                    w as u16,
                    h as u16,
                    &bytes,
                    region,
                    async_dma != 0,
                );
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_display_flush_rect_from_psram",
            |mut caller: Caller<'_, HostState>,
             x: u32,
             y: u32,
             w: u32,
             h: u32,
             psram_addr: u32,
             async_dma: u32| {
                harvest_cycles_caller(&mut caller);
                caller.data_mut().board.display_flush_rect_from_psram(
                    x as u16,
                    y as u16,
                    w as u16,
                    h as u16,
                    psram_addr,
                    async_dma != 0,
                );
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_display_wait_dma_done",
            |mut caller: Caller<'_, HostState>| {
                harvest_cycles_caller(&mut caller);
                caller.data_mut().board.display_wait_dma_done();
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_display_is_dma_busy",
            |mut caller: Caller<'_, HostState>| -> u32 {
                harvest_cycles_caller(&mut caller);
                caller.data().board.display_is_dma_busy() as u32
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_display_scanline",
            |mut caller: Caller<'_, HostState>| -> u32 {
                harvest_cycles_caller(&mut caller);
                caller.data().board.display_scanline() as u32
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_touch_read",
            |mut caller: Caller<'_, HostState>, out_ptr: u32| {
                harvest_cycles_caller(&mut caller);
                if !guest_range_valid(&caller, out_ptr, TOUCH_STATE_SIZE) {
                    return;
                }
                let val = caller.data_mut().board.touch_read();
                let buf = encode_touch_state(&val);
                let _ = write_guest_bytes_checked(&mut caller, out_ptr, &buf);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_imu_read",
            |mut caller: Caller<'_, HostState>, out_ptr: u32| {
                harvest_cycles_caller(&mut caller);
                if !guest_range_valid(&caller, out_ptr, IMU_SAMPLE_SIZE) {
                    return;
                }
                let val = caller.data_mut().board.imu_read();
                let buf = encode_imu_sample(&val);
                let _ = write_guest_bytes_checked(&mut caller, out_ptr, &buf);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_pmic_read",
            |mut caller: Caller<'_, HostState>, out_ptr: u32| {
                harvest_cycles_caller(&mut caller);
                if !guest_range_valid(&caller, out_ptr, PMIC_STATUS_SIZE) {
                    return;
                }
                let val = caller.data_mut().board.pmic_read();
                let buf = encode_pmic_status(&val);
                let _ = write_guest_bytes_checked(&mut caller, out_ptr, &buf);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_rtc_read",
            |mut caller: Caller<'_, HostState>, out_ptr: u32| {
                harvest_cycles_caller(&mut caller);
                if !guest_range_valid(&caller, out_ptr, RTC_DATETIME_SIZE) {
                    return;
                }
                let val = caller.data_mut().board.rtc_read();
                let buf = encode_rtc_datetime(&val);
                let _ = write_guest_bytes_checked(&mut caller, out_ptr, &buf);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_buttons_read",
            |mut caller: Caller<'_, HostState>, out_ptr: u32| {
                harvest_cycles_caller(&mut caller);
                if !guest_range_valid(&caller, out_ptr, BUTTON_STATE_SIZE) {
                    return;
                }
                let val = caller.data_mut().board.buttons_read();
                let buf = encode_button_state(&val);
                let _ = write_guest_bytes_checked(&mut caller, out_ptr, &buf);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_wifi_set_enabled",
            |mut caller: Caller<'_, HostState>, en: u32| {
                harvest_cycles_caller(&mut caller);
                caller.data_mut().board.wifi_set_enabled(en != 0);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_wifi_connect",
            |mut caller: Caller<'_, HostState>,
             ssid_ptr: u32,
             ssid_len: u32,
             pass_ptr: u32,
             pass_len: u32| {
                harvest_cycles_caller(&mut caller);
                let Some(ssid_raw) = read_guest_bytes_checked(&mut caller, ssid_ptr, ssid_len, 128)
                else {
                    return;
                };
                let Some(pass_raw) = read_guest_bytes_checked(&mut caller, pass_ptr, pass_len, 128)
                else {
                    return;
                };
                let ssid = String::from_utf8_lossy(&ssid_raw).to_string();
                let pass = String::from_utf8_lossy(&pass_raw).to_string();
                caller.data_mut().board.wifi_connect(&ssid, &pass);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_wifi_disconnect",
            |mut caller: Caller<'_, HostState>| {
                harvest_cycles_caller(&mut caller);
                caller.data_mut().board.wifi_disconnect();
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_wifi_scan_start",
            |mut caller: Caller<'_, HostState>| {
                harvest_cycles_caller(&mut caller);
                caller.data_mut().board.wifi_scan_start();
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_wifi_scan_results",
            |mut caller: Caller<'_, HostState>, out_ptr: u32, max_count: u32| -> u32 {
                harvest_cycles_caller(&mut caller);
                let cap = (max_count as usize).min(16);
                let total_bytes = cap * WIFI_AP_RECORD_SIZE;
                if cap == 0 || !guest_range_valid(&caller, out_ptr, total_bytes) {
                    return 0;
                }
                let mut aps = vec![WifiApRecord::default(); cap];
                let n = caller.data().board.wifi_scan_results(&mut aps);
                for (i, ap) in aps.iter().take(n).enumerate() {
                    let buf = encode_wifi_ap_record(ap);
                    let offset = out_ptr.saturating_add((i * WIFI_AP_RECORD_SIZE) as u32);
                    if !write_guest_bytes_checked(&mut caller, offset, &buf) {
                        return i as u32;
                    }
                }
                n as u32
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_wifi_status",
            |mut caller: Caller<'_, HostState>, out_ptr: u32| {
                harvest_cycles_caller(&mut caller);
                if !guest_range_valid(&caller, out_ptr, WIFI_STATUS_SIZE) {
                    return;
                }
                let val = caller.data().board.wifi_status();
                let buf = encode_wifi_status(&val);
                let _ = write_guest_bytes_checked(&mut caller, out_ptr, &buf);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_http_get",
            |mut caller: Caller<'_, HostState>, url_ptr: u32, url_len: u32| -> u32 {
                harvest_cycles_caller(&mut caller);
                let Some(url_raw) =
                    read_guest_bytes_checked(&mut caller, url_ptr, url_len, MAX_CONTROL_STR_BYTES)
                else {
                    return 0;
                };
                let url = String::from_utf8_lossy(&url_raw).to_string();
                caller.data_mut().board.http_get(&url)
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_http_poll",
            |mut caller: Caller<'_, HostState>,
             req_id: u32,
             buf_ptr: u32,
             buf_len: u32,
             res_ptr: u32| {
                harvest_cycles_caller(&mut caller);
                if !guest_range_valid(&caller, res_ptr, HTTP_POLL_RESULT_SIZE) {
                    return;
                }
                let cap = clamped_guest_len(&caller, buf_ptr, buf_len, MAX_HTTP_BODY_BYTES);
                let mut tmp = vec![0u8; cap];
                let res = caller.data_mut().board.http_poll(req_id, &mut tmp);
                let n = (res.body_len as usize).min(cap);
                if n > 0 {
                    let _ = write_guest_bytes_checked(&mut caller, buf_ptr, &tmp[..n]);
                }
                let encoded = encode_http_poll_result(&res);
                let _ = write_guest_bytes_checked(&mut caller, res_ptr, &encoded);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_ble_set_enabled",
            |mut caller: Caller<'_, HostState>, en: u32| {
                harvest_cycles_caller(&mut caller);
                caller.data_mut().board.ble_set_enabled(en != 0);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_ble_set_advertising",
            |mut caller: Caller<'_, HostState>, adv: u32, name_ptr: u32, name_len: u32| {
                harvest_cycles_caller(&mut caller);
                let Some(name_raw) = read_guest_bytes_checked(&mut caller, name_ptr, name_len, 128)
                else {
                    return;
                };
                let name = String::from_utf8_lossy(&name_raw).to_string();
                caller.data_mut().board.ble_set_advertising(adv != 0, &name);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_ble_status",
            |mut caller: Caller<'_, HostState>, out_ptr: u32| {
                harvest_cycles_caller(&mut caller);
                if !guest_range_valid(&caller, out_ptr, BLE_STATUS_SIZE) {
                    return;
                }
                let val = caller.data().board.ble_status();
                let buf = encode_ble_status(&val);
                let _ = write_guest_bytes_checked(&mut caller, out_ptr, &buf);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_ble_notify",
            |mut caller: Caller<'_, HostState>, ptr: u32, len: u32| -> u32 {
                harvest_cycles_caller(&mut caller);
                let Some(bytes) =
                    read_guest_bytes_checked(&mut caller, ptr, len, MAX_BLE_CHUNK_BYTES)
                else {
                    return 0;
                };
                caller.data_mut().board.ble_notify(&bytes) as u32
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_ble_poll_rx",
            |mut caller: Caller<'_, HostState>, ptr: u32, len: u32| -> u32 {
                harvest_cycles_caller(&mut caller);
                let cap = clamped_guest_len(&caller, ptr, len, MAX_BLE_CHUNK_BYTES);
                if cap == 0 {
                    return 0;
                }
                let mut buf = vec![0u8; cap];
                let n = caller.data_mut().board.ble_poll_rx(&mut buf);
                if n > 0 && !write_guest_bytes_checked(&mut caller, ptr, &buf[..n]) {
                    return 0;
                }
                n as u32
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_psram_alloc",
            |mut caller: Caller<'_, HostState>, bytes: u32| -> i32 {
                harvest_cycles_caller(&mut caller);
                match caller.data_mut().board.psram_alloc(bytes) {
                    Some(addr) => addr as i32,
                    None => -1,
                }
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_psram_reset_heap",
            |mut caller: Caller<'_, HostState>| {
                harvest_cycles_caller(&mut caller);
                caller.data_mut().board.psram_reset_heap();
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_psram_read_u16",
            |mut caller: Caller<'_, HostState>, addr: u32| -> u32 {
                harvest_cycles_caller(&mut caller);
                caller.data_mut().board.psram_read_u16(addr) as u32
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_psram_write_u16",
            |mut caller: Caller<'_, HostState>, addr: u32, val: u32| {
                harvest_cycles_caller(&mut caller);
                caller.data_mut().board.psram_write_u16(addr, val as u16);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_psram_read_slice",
            |mut caller: Caller<'_, HostState>, addr: u32, dst_ptr: u32, len: u32| {
                harvest_cycles_caller(&mut caller);
                let max_psram = PSRAM_BYTES.saturating_sub(addr as usize);
                let max_copy = max_psram.min(INTERNAL_SRAM_BYTES);
                let cap = clamped_guest_len(&caller, dst_ptr, len, max_copy);
                if cap == 0 || cap != len as usize {
                    return;
                }
                let mut tmp = vec![0u8; cap];
                caller.data_mut().board.psram_read_slice(addr, &mut tmp);
                let _ = write_guest_bytes_checked(&mut caller, dst_ptr, &tmp);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_psram_write_slice",
            |mut caller: Caller<'_, HostState>, addr: u32, src_ptr: u32, len: u32| {
                harvest_cycles_caller(&mut caller);
                let max_psram = PSRAM_BYTES.saturating_sub(addr as usize);
                let max_copy = max_psram.min(INTERNAL_SRAM_BYTES);
                let Some(bytes) = read_guest_bytes_checked(&mut caller, src_ptr, len, max_copy)
                else {
                    return;
                };
                caller.data_mut().board.psram_write_slice(addr, &bytes);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_report_sram_usage",
            |mut caller: Caller<'_, HostState>, bytes: u32| {
                caller.data_mut().board.report_sram_usage(bytes);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_time_us",
            |mut caller: Caller<'_, HostState>| -> u64 {
                harvest_cycles_caller(&mut caller);
                caller.data().board.time_us()
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_delay_us",
            |mut caller: Caller<'_, HostState>, us: u32| {
                harvest_cycles_caller(&mut caller);
                caller.data_mut().board.delay_us(us);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_log_str",
            |mut caller: Caller<'_, HostState>, ptr: u32, len: u32| {
                let Some(bytes) =
                    read_guest_bytes_checked(&mut caller, ptr, len, MAX_CONTROL_STR_BYTES)
                else {
                    return;
                };
                let s = String::from_utf8_lossy(&bytes).to_string();
                caller.data_mut().board.log_str(&s);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_set_debug_label",
            |mut caller: Caller<'_, HostState>, ptr: u32, len: u32| {
                let Some(bytes) = read_guest_bytes_checked(&mut caller, ptr, len, 256) else {
                    return;
                };
                let s = String::from_utf8_lossy(&bytes).to_string();
                caller.data_mut().board.set_debug_label(&s);
            },
        ))?;

        Ok(())
    }
}

fn harvest_cycles_caller(caller: &mut Caller<'_, HostState>) {
    let (g0, g1, g2, g3, g4, g5) = {
        let st = caller.data();
        (
            st.g_alu,
            st.g_muldiv,
            st.g_fpu32,
            st.g_f64soft,
            st.g_branch,
            st.g_mem,
        )
    };
    let mut take = |g: Option<Global>| -> u64 {
        let Some(g) = g else { return 0 };
        let v = g.get(&mut *caller).i64().unwrap_or(0).max(0) as u64;
        if v > 0 {
            let _ = g.set(&mut *caller, wasmtime::Val::I64(0));
        }
        v
    };
    let cyc = CycleBreakdown {
        alu_cycles: take(g0),
        muldiv_cycles: take(g1),
        fpu_f32_cycles: take(g2),
        f64_softfloat_cycles: take(g3),
        branch_cycles: take(g4),
        sram_mem_cycles: take(g5),
        psram_stall_cycles: 0,
        radio_isr_cycles: 0,
    };
    if cyc.total() > 0 {
        caller.data_mut().board.commit_guest_cycles(cyc);
    }
}

fn harvest_cycles_store(store: &mut Store<HostState>) {
    let (g0, g1, g2, g3, g4, g5) = {
        let st = store.data();
        (
            st.g_alu,
            st.g_muldiv,
            st.g_fpu32,
            st.g_f64soft,
            st.g_branch,
            st.g_mem,
        )
    };
    let mut take = |g: Option<Global>| -> u64 {
        let Some(g) = g else { return 0 };
        let v = g.get(&mut *store).i64().unwrap_or(0).max(0) as u64;
        if v > 0 {
            let _ = g.set(&mut *store, wasmtime::Val::I64(0));
        }
        v
    };
    let cyc = CycleBreakdown {
        alu_cycles: take(g0),
        muldiv_cycles: take(g1),
        fpu_f32_cycles: take(g2),
        f64_softfloat_cycles: take(g3),
        branch_cycles: take(g4),
        sram_mem_cycles: take(g5),
        psram_stall_cycles: 0,
        radio_isr_cycles: 0,
    };
    if cyc.total() > 0 {
        store.data_mut().board.commit_guest_cycles(cyc);
    }
}

// ── Checked guest memory access helpers ─────────────────────────────────────────────────────────

fn guest_range_valid(caller: &Caller<'_, HostState>, ptr: u32, len: usize) -> bool {
    let Some(mem) = caller.data().memory else {
        return false;
    };
    let data_len = mem.data_size(caller);
    let Some(end) = (ptr as usize).checked_add(len) else {
        return false;
    };
    end <= data_len
}

fn clamped_guest_len(
    caller: &Caller<'_, HostState>,
    ptr: u32,
    requested: u32,
    max_cap: usize,
) -> usize {
    let Some(mem) = caller.data().memory else {
        return 0;
    };
    let data_len = mem.data_size(caller);
    let start = ptr as usize;
    if start > data_len {
        return 0;
    }
    (requested as usize).min(max_cap).min(data_len - start)
}

fn read_guest_bytes_checked(
    caller: &mut Caller<'_, HostState>,
    ptr: u32,
    len: u32,
    max_cap: usize,
) -> Option<Vec<u8>> {
    let len_usize = len as usize;
    if len_usize > max_cap {
        return None;
    }
    let mem = caller.data().memory?;
    let data = mem.data(&*caller);
    let start = ptr as usize;
    let end = start.checked_add(len_usize)?;
    if end > data.len() {
        return None;
    }
    Some(data[start..end].to_vec())
}

fn write_guest_bytes_checked(caller: &mut Caller<'_, HostState>, ptr: u32, src: &[u8]) -> bool {
    let Some(mem) = caller.data().memory else {
        return false;
    };
    let data = mem.data_mut(&mut *caller);
    let start = ptr as usize;
    let Some(end) = start.checked_add(src.len()) else {
        return false;
    };
    if end > data.len() {
        return false;
    }
    data[start..end].copy_from_slice(src);
    true
}

// ── Explicit little-endian #[repr(C)] ABI serializers (zero unsafe, zero uninit padding) ───────

const TOUCH_STATE_SIZE: usize = 14;
const IMU_SAMPLE_SIZE: usize = 28;
const PMIC_STATUS_SIZE: usize = 8;
const RTC_DATETIME_SIZE: usize = 8;
const BUTTON_STATE_SIZE: usize = 4;
const WIFI_STATUS_SIZE: usize = 16;
const WIFI_AP_RECORD_SIZE: usize = 36;
const HTTP_POLL_RESULT_SIZE: usize = 8;
const BLE_STATUS_SIZE: usize = 6;

fn encode_touch_state(v: &TouchState) -> [u8; TOUCH_STATE_SIZE] {
    let mut b = [0u8; TOUCH_STATE_SIZE];
    b[0] = v.count;
    for (i, pt) in v.points.iter().enumerate() {
        let base = 2 + i * 6;
        b[base] = pt.active as u8;
        b[base + 1] = pt.id;
        b[base + 2..base + 4].copy_from_slice(&pt.x.to_le_bytes());
        b[base + 4..base + 6].copy_from_slice(&pt.y.to_le_bytes());
    }
    b
}

fn encode_imu_sample(v: &ImuSample) -> [u8; IMU_SAMPLE_SIZE] {
    let mut b = [0u8; IMU_SAMPLE_SIZE];
    b[0..4].copy_from_slice(&v.ax.to_le_bytes());
    b[4..8].copy_from_slice(&v.ay.to_le_bytes());
    b[8..12].copy_from_slice(&v.az.to_le_bytes());
    b[12..16].copy_from_slice(&v.gx.to_le_bytes());
    b[16..20].copy_from_slice(&v.gy.to_le_bytes());
    b[20..24].copy_from_slice(&v.gz.to_le_bytes());
    b[24..28].copy_from_slice(&v.temp_c.to_le_bytes());
    b
}

fn encode_pmic_status(v: &PmicStatus) -> [u8; PMIC_STATUS_SIZE] {
    let mut b = [0u8; PMIC_STATUS_SIZE];
    b[0..2].copy_from_slice(&v.battery_mv.to_le_bytes());
    b[2] = v.battery_pct;
    b[3] = v.charging as u8;
    b[4] = v.vbus_present as u8;
    b[6..8].copy_from_slice(&v.power_mw.to_le_bytes());
    b
}

fn encode_rtc_datetime(v: &RtcDateTime) -> [u8; RTC_DATETIME_SIZE] {
    let mut b = [0u8; RTC_DATETIME_SIZE];
    b[0..2].copy_from_slice(&v.year.to_le_bytes());
    b[2] = v.month;
    b[3] = v.day;
    b[4] = v.hour;
    b[5] = v.minute;
    b[6] = v.second;
    b
}

fn encode_button_state(v: &ButtonState) -> [u8; BUTTON_STATE_SIZE] {
    [
        v.boot_pressed as u8,
        v.pwr_pressed as u8,
        v.boot_just_pressed as u8,
        v.pwr_just_pressed as u8,
    ]
}

fn encode_wifi_status(v: &WifiStatus) -> [u8; WIFI_STATUS_SIZE] {
    let mut b = [0u8; WIFI_STATUS_SIZE];
    b[0] = v.state as u8;
    b[1] = v.rssi_dbm as u8;
    b[2] = v.channel;
    b[3..7].copy_from_slice(&v.ip);
    b[8..12].copy_from_slice(&v.tx_packets.to_le_bytes());
    b[12..16].copy_from_slice(&v.rx_packets.to_le_bytes());
    b
}

fn encode_wifi_ap_record(v: &WifiApRecord) -> [u8; WIFI_AP_RECORD_SIZE] {
    let mut b = [0u8; WIFI_AP_RECORD_SIZE];
    b[0..32].copy_from_slice(&v.ssid);
    b[32] = v.ssid_len;
    b[33] = v.rssi_dbm as u8;
    b[34] = v.channel;
    b[35] = v.auth_open as u8;
    b
}

fn encode_http_poll_result(v: &HttpPollResult) -> [u8; HTTP_POLL_RESULT_SIZE] {
    let mut b = [0u8; HTTP_POLL_RESULT_SIZE];
    b[0] = v.state as u8;
    b[2..4].copy_from_slice(&v.http_code.to_le_bytes());
    b[4..8].copy_from_slice(&v.body_len.to_le_bytes());
    b
}

fn encode_ble_status(v: &BleStatus) -> [u8; BLE_STATUS_SIZE] {
    let mut b = [0u8; BLE_STATUS_SIZE];
    b[0] = v.state as u8;
    b[1] = v.rssi_dbm as u8;
    b[2..4].copy_from_slice(&v.mtu.to_le_bytes());
    b[4..6].copy_from_slice(&v.rx_pending.to_le_bytes());
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};
    use waveshare_175c_hal::types::TouchPoint;

    #[test]
    fn abi_serializer_layouts_match_repr_c() {
        assert_eq!(size_of::<TouchPoint>(), 6);
        assert_eq!(size_of::<TouchState>(), TOUCH_STATE_SIZE);
        assert_eq!(offset_of!(TouchState, points), 2);

        assert_eq!(size_of::<ImuSample>(), IMU_SAMPLE_SIZE);
        assert_eq!(offset_of!(ImuSample, temp_c), 24);

        assert_eq!(size_of::<PmicStatus>(), PMIC_STATUS_SIZE);
        assert_eq!(offset_of!(PmicStatus, power_mw), 6);

        assert_eq!(size_of::<RtcDateTime>(), RTC_DATETIME_SIZE);
        assert_eq!(offset_of!(RtcDateTime, second), 6);

        assert_eq!(size_of::<ButtonState>(), BUTTON_STATE_SIZE);

        assert_eq!(size_of::<WifiStatus>(), WIFI_STATUS_SIZE);
        assert_eq!(offset_of!(WifiStatus, ip), 3);
        assert_eq!(offset_of!(WifiStatus, tx_packets), 8);
        assert_eq!(offset_of!(WifiStatus, rx_packets), 12);

        assert_eq!(size_of::<WifiApRecord>(), WIFI_AP_RECORD_SIZE);
        assert_eq!(offset_of!(WifiApRecord, auth_open), 35);

        assert_eq!(size_of::<HttpPollResult>(), HTTP_POLL_RESULT_SIZE);
        assert_eq!(offset_of!(HttpPollResult, http_code), 2);
        assert_eq!(offset_of!(HttpPollResult, body_len), 4);

        assert_eq!(size_of::<BleStatus>(), BLE_STATUS_SIZE);
        assert_eq!(offset_of!(BleStatus, mtu), 2);
        assert_eq!(offset_of!(BleStatus, rx_pending), 4);
    }

    #[test]
    fn rejects_invalid_wasm_before_rewriting() {
        let err = instrument_wasm_with_xtensa_cycles(b"not valid wasm").unwrap_err();
        assert!(err.contains("Invalid WASM module"), "unexpected err: {err}");
    }
}
