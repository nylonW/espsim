//! `wasmtime` Cranelift JIT runner wired to [`esp32s3_soc::VirtualBoard`].
//!
//! Executes any `#![no_std]` Rust OS compiled for `wasm32-unknown-unknown` with:
//! - Deterministic basic-block Xtensa LX7 @ 240 MHz cycle metering
//! - Real-time mid-frame cycle harvesting on every HAL call (so `time_us`, DMA, and TE scanlines stay 100% locked!)
//! - Hard 512 KB Internal SRAM tracking + 8 MB Octal PSRAM 32 KB DCache simulation

pub mod instrument;

use std::path::Path;

use esp32s3_soc::profiler::{CycleBreakdown, FrameMetrics};
use esp32s3_soc::VirtualBoard;
use instrument::{
    instrument_wasm_with_xtensa_cycles, GLOBAL_ALU, GLOBAL_BRANCH, GLOBAL_F64SOFT, GLOBAL_FPU32,
    GLOBAL_MEM, GLOBAL_MULDIV,
};
use wasmtime::{
    Caller, Config, Engine, Global, Instance, Linker, Memory, Module, Store, TypedFunc,
};
use waveshare_175c_hal::types::{ColorMode, MemoryRegion, WifiApRecord};
use waveshare_175c_hal::BoardHal;

struct HostState {
    board: VirtualBoard,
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
        let raw = std::fs::read(path)
            .map_err(|e| format!("Failed to read WASM file '{}': {e}", path.display()))?;
        Self::from_bytes(&raw, board)
    }

    pub fn from_bytes(raw_wasm: &[u8], board: VirtualBoard) -> Result<Self, String> {
        let instrumented = instrument_wasm_with_xtensa_cycles(raw_wasm)?;

        let mut config = Config::new();
        config.cranelift_opt_level(wasmtime::OptLevel::Speed);
        let engine = Engine::new(&config).map_err(|e| format!("Wasmtime engine error: {e}"))?;
        let module =
            Module::new(&engine, &instrumented).map_err(|e| format!("WASM compile error: {e}"))?;

        let mut linker: Linker<HostState> = Linker::new(&engine);
        Self::register_hal_imports(&mut linker)?;

        let mut store = Store::new(
            &engine,
            HostState {
                board,
                g_alu: None,
                g_muldiv: None,
                g_fpu32: None,
                g_f64soft: None,
                g_branch: None,
                g_mem: None,
                memory: None,
            },
        );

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
                let bytes = read_guest_bytes(&mut caller, ptr, len);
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
                let val = caller.data_mut().board.touch_read();
                write_guest_pod(&mut caller, out_ptr, &val);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_imu_read",
            |mut caller: Caller<'_, HostState>, out_ptr: u32| {
                harvest_cycles_caller(&mut caller);
                let val = caller.data_mut().board.imu_read();
                write_guest_pod(&mut caller, out_ptr, &val);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_pmic_read",
            |mut caller: Caller<'_, HostState>, out_ptr: u32| {
                harvest_cycles_caller(&mut caller);
                let val = caller.data_mut().board.pmic_read();
                write_guest_pod(&mut caller, out_ptr, &val);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_rtc_read",
            |mut caller: Caller<'_, HostState>, out_ptr: u32| {
                harvest_cycles_caller(&mut caller);
                let val = caller.data_mut().board.rtc_read();
                write_guest_pod(&mut caller, out_ptr, &val);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_buttons_read",
            |mut caller: Caller<'_, HostState>, out_ptr: u32| {
                harvest_cycles_caller(&mut caller);
                let val = caller.data_mut().board.buttons_read();
                write_guest_pod(&mut caller, out_ptr, &val);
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
                let ssid =
                    String::from_utf8_lossy(&read_guest_bytes(&mut caller, ssid_ptr, ssid_len))
                        .to_string();
                let pass =
                    String::from_utf8_lossy(&read_guest_bytes(&mut caller, pass_ptr, pass_len))
                        .to_string();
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
                let mut aps = vec![WifiApRecord::default(); cap];
                let n = caller.data().board.wifi_scan_results(&mut aps);
                let rec_size = std::mem::size_of::<WifiApRecord>() as u32;
                for (i, ap) in aps.iter().take(n).enumerate() {
                    write_guest_pod(&mut caller, out_ptr + (i as u32) * rec_size, ap);
                }
                n as u32
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_wifi_status",
            |mut caller: Caller<'_, HostState>, out_ptr: u32| {
                harvest_cycles_caller(&mut caller);
                let val = caller.data().board.wifi_status();
                write_guest_pod(&mut caller, out_ptr, &val);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_http_get",
            |mut caller: Caller<'_, HostState>, url_ptr: u32, url_len: u32| -> u32 {
                harvest_cycles_caller(&mut caller);
                let url = String::from_utf8_lossy(&read_guest_bytes(&mut caller, url_ptr, url_len))
                    .to_string();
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
                let cap = (buf_len as usize).min(32 * 1024);
                let mut tmp = vec![0u8; cap];
                let res = caller.data_mut().board.http_poll(req_id, &mut tmp);
                let n = (res.body_len as usize).min(cap);
                if n > 0 {
                    write_guest_bytes(&mut caller, buf_ptr, &tmp[..n]);
                }
                write_guest_pod(&mut caller, res_ptr, &res);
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
                let name =
                    String::from_utf8_lossy(&read_guest_bytes(&mut caller, name_ptr, name_len))
                        .to_string();
                caller.data_mut().board.ble_set_advertising(adv != 0, &name);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_ble_status",
            |mut caller: Caller<'_, HostState>, out_ptr: u32| {
                harvest_cycles_caller(&mut caller);
                let val = caller.data().board.ble_status();
                write_guest_pod(&mut caller, out_ptr, &val);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_ble_notify",
            |mut caller: Caller<'_, HostState>, ptr: u32, len: u32| -> u32 {
                harvest_cycles_caller(&mut caller);
                let bytes = read_guest_bytes(&mut caller, ptr, len);
                caller.data_mut().board.ble_notify(&bytes) as u32
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_ble_poll_rx",
            |mut caller: Caller<'_, HostState>, ptr: u32, len: u32| -> u32 {
                harvest_cycles_caller(&mut caller);
                let mut buf = vec![0u8; len as usize];
                let n = caller.data_mut().board.ble_poll_rx(&mut buf);
                if n > 0 {
                    write_guest_bytes(&mut caller, ptr, &buf[..n]);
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
                let mut tmp = vec![0u8; len as usize];
                caller.data_mut().board.psram_read_slice(addr, &mut tmp);
                write_guest_bytes(&mut caller, dst_ptr, &tmp);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_psram_write_slice",
            |mut caller: Caller<'_, HostState>, addr: u32, src_ptr: u32, len: u32| {
                harvest_cycles_caller(&mut caller);
                let bytes = read_guest_bytes(&mut caller, src_ptr, len);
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
                let bytes = read_guest_bytes(&mut caller, ptr, len);
                let s = String::from_utf8_lossy(&bytes).to_string();
                caller.data_mut().board.log_str(&s);
            },
        ))?;

        wrap(linker.func_wrap(
            "env",
            "esp_set_debug_label",
            |mut caller: Caller<'_, HostState>, ptr: u32, len: u32| {
                let bytes = read_guest_bytes(&mut caller, ptr, len);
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

fn read_guest_bytes(caller: &mut Caller<'_, HostState>, ptr: u32, len: u32) -> Vec<u8> {
    let Some(mem) = caller.data().memory else {
        return Vec::new();
    };
    let data = mem.data(&*caller);
    let start = ptr as usize;
    let end = start.saturating_add(len as usize).min(data.len());
    if start < end {
        data[start..end].to_vec()
    } else {
        Vec::new()
    }
}

fn write_guest_bytes(caller: &mut Caller<'_, HostState>, ptr: u32, src: &[u8]) {
    let Some(mem) = caller.data().memory else {
        return;
    };
    let data = mem.data_mut(&mut *caller);
    let start = ptr as usize;
    let end = start.saturating_add(src.len()).min(data.len());
    if start < end {
        data[start..end].copy_from_slice(&src[..end - start]);
    }
}

fn write_guest_pod<T: Copy>(caller: &mut Caller<'_, HostState>, ptr: u32, val: &T) {
    let bytes = unsafe {
        std::slice::from_raw_parts(val as *const T as *const u8, std::mem::size_of::<T>())
    };
    write_guest_bytes(caller, ptr, bytes);
}
