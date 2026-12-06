//! Android JNI bridge (`libespsim_android.so`) for the 1:1 hardware-constrained
//! Waveshare ESP32-S3-Touch-AMOLED-1.75C simulator (`espsim`).
//!
//! Runs the exact same `esp32s3-soc` physics engine and `esp32s3-wasm-vm` deterministic
//! Xtensa LX7 cycle-metered Cranelift JIT on Android ARM64/x86_64, wired directly to:
//! - Android `SensorManager` Accelerometer + Gyroscope -> QMI8658 6-axis IMU
//! - Android Multi-touch -> CST9217 2-point capacitive touch controller
//! - Android `BatteryManager` -> AXP2101 PMIC telemetry
//! - Android local timezone -> PCF85063 RTC
//! - Android `HttpURLConnection` -> non-blocking Wi-Fi HTTP/HTTPS bridge

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use esp32s3_soc::http_bridge::{HttpCompleted, HttpFetcher};
use esp32s3_soc::profiler::{CycleBreakdown, FrameMetrics};
use esp32s3_soc::{SocConfig, VirtualBoard};
use esp32s3_wasm_vm::{WasmGuestRunner, MAX_WASM_MODULE_BYTES};
use jni::objects::{GlobalRef, JByteArray, JClass, JFloatArray, JObject, JString, JValue};
use jni::sys::{jboolean, jfloat, jint, jlong, jstring, JNI_TRUE};
use jni::JNIEnv;
use os_starter::StarterOs;
use waveshare_175c_hal::hw::{DISPLAY_HEIGHT, DISPLAY_PIXELS, DISPLAY_WIDTH, FRAME_PERIOD_US};
use waveshare_175c_hal::types::{ImuSample, TouchPoint, TouchState};
use waveshare_175c_hal::WaveshareOs;

const PIXEL_BUFFER_BYTES: usize = DISPLAY_PIXELS * 4;
const TELEMETRY_LEN: usize = 27;

type SessionRegistry = Mutex<HashMap<jlong, Arc<Mutex<SimSession>>>>;

fn session_registry() -> &'static SessionRegistry {
    static REGISTRY: OnceLock<SessionRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_session_id() -> jlong {
    static NEXT_ID: AtomicI64 = AtomicI64::new(1);
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

enum AndroidRunner {
    Wasm {
        bytes: Vec<u8>,
        runner: Box<WasmGuestRunner>,
    },
    Native {
        board: Box<VirtualBoard>,
        os: Box<StarterOs>,
        initialized: bool,
    },
}

impl AndroidRunner {
    fn new_native(mut board: VirtualBoard) -> Self {
        let mut os = Box::new(StarterOs::new());
        os.init(&mut board);
        Self::Native {
            board: Box::new(board),
            os,
            initialized: true,
        }
    }

    fn new_wasm(bytes: Vec<u8>, board: VirtualBoard) -> Result<Self, String> {
        let mut runner = WasmGuestRunner::from_bytes(&bytes, board)?;
        runner.init()?;
        Ok(Self::Wasm {
            bytes,
            runner: Box::new(runner),
        })
    }

    fn mode_name(&self) -> &'static str {
        match self {
            Self::Wasm { .. } => "WASM Deterministic Xtensa-LX7 VM",
            Self::Native { .. } => "Native Starter OS (Exact Bus Physics)",
        }
    }

    fn board(&self) -> &VirtualBoard {
        match self {
            Self::Wasm { runner, .. } => runner.board(),
            Self::Native { board, .. } => board.as_ref(),
        }
    }

    fn board_mut(&mut self) -> &mut VirtualBoard {
        match self {
            Self::Wasm { runner, .. } => runner.board_mut(),
            Self::Native { board, .. } => board.as_mut(),
        }
    }

    fn step_frame(&mut self) -> Result<FrameMetrics, String> {
        match self {
            Self::Wasm { runner, .. } => runner.step_frame(),
            Self::Native {
                board,
                os,
                initialized,
            } => {
                if !*initialized {
                    os.init(board.as_mut());
                    *initialized = true;
                }
                board.begin_frame();
                let t0 = Instant::now();
                os.tick(board.as_mut());
                let host_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
                let est_esp_us = host_us * board.config.native_slowdown_factor;
                let est_cycles = (est_esp_us * 240.0) as u64;
                board.commit_guest_cycles(CycleBreakdown {
                    alu_cycles: est_cycles,
                    ..Default::default()
                });
                Ok(board.end_frame())
            }
        }
    }
}

/// Complete Android simulator session owned via opaque JNI handle.
pub struct SimSession {
    runner: AndroidRunner,
    http_fetcher: Option<HttpFetcher>,
    virtual_budget_us: f64,
    last_metrics: Option<FrameMetrics>,
    last_error: String,
    // Preserved across OS reloads
    utc_offset_sec: i32,
    battery_pct: u8,
    charging: bool,
    vbus_present: bool,
    last_external_imu: Option<ImuSample>,
}

impl SimSession {
    fn new(config: SocConfig, utc_offset_sec: i32, http_fetcher: Option<HttpFetcher>) -> Self {
        let mut board = VirtualBoard::new(config);
        board.rtc_utc_offset_sec = utc_offset_sec;
        board.http_bridge.set_custom_fetcher(http_fetcher.clone());
        let mut runner = AndroidRunner::new_native(board);
        let first = runner.step_frame().ok();
        Self {
            runner,
            http_fetcher,
            virtual_budget_us: 0.0,
            last_metrics: first,
            last_error: String::new(),
            utc_offset_sec,
            battery_pct: 86,
            charging: true,
            vbus_present: true,
            last_external_imu: None,
        }
    }

    fn make_fresh_board(&self) -> VirtualBoard {
        let prev = self.runner.board();
        let cfg = SocConfig {
            qspi_clock_mhz: prev.display.qspi_clock_mhz,
            dual_core_enabled: prev.config.dual_core_enabled,
            native_slowdown_factor: prev.config.native_slowdown_factor,
            wifi_enabled_default: prev.radio.wifi_enabled,
            ble_enabled_default: prev.radio.ble_enabled,
            ..prev.config
        };
        let mut board = VirtualBoard::new(cfg);
        board.rtc_utc_offset_sec = self.utc_offset_sec;
        board.battery_pct = self.battery_pct;
        board.charging = self.charging;
        board.vbus_present = self.vbus_present;
        board
            .http_bridge
            .set_custom_fetcher(self.http_fetcher.clone());
        if let Some(ext) = self.last_external_imu {
            board.imu.set_external_sample(ext);
        }
        board
    }

    fn load_wasm(&mut self, bytes: Vec<u8>) -> Result<(), String> {
        let board = self.make_fresh_board();
        let mut new_runner = AndroidRunner::new_wasm(bytes, board)?;
        let first = new_runner.step_frame()?;
        self.runner = new_runner;
        self.virtual_budget_us = 0.0;
        self.last_metrics = Some(first);
        self.last_error.clear();
        Ok(())
    }

    fn load_native_starter(&mut self) {
        let board = self.make_fresh_board();
        let mut new_runner = AndroidRunner::new_native(board);
        let first = new_runner.step_frame().ok();
        self.runner = new_runner;
        self.virtual_budget_us = 0.0;
        self.last_metrics = first;
        self.last_error.clear();
    }

    fn reload(&mut self) -> Result<(), String> {
        match &self.runner {
            AndroidRunner::Wasm { bytes, .. } => {
                let cloned = bytes.clone();
                self.load_wasm(cloned)
            }
            AndroidRunner::Native { .. } => {
                self.load_native_starter();
                Ok(())
            }
        }
    }

    fn step_tick(&mut self, dt_sec: f32, realtime_pacing: bool) -> Result<i32, String> {
        let mut stepped = 0i32;
        if realtime_pacing {
            let wall_dt_us = (dt_sec.clamp(0.0, 0.05) as f64) * 1_000_000.0;
            self.virtual_budget_us = (self.virtual_budget_us + wall_dt_us).min(50_000.0);

            let mut steps = 0u32;
            while self.virtual_budget_us >= 0.0 && steps < 2 {
                let m = self.runner.step_frame()?;
                self.virtual_budget_us -= (m.frame_time_ms * 1000.0).max(FRAME_PERIOD_US * 0.5);
                self.last_metrics = Some(m);
                steps += 1;
                stepped += 1;
            }
        } else {
            let m = self.runner.step_frame()?;
            self.last_metrics = Some(m);
            stepped = 1;
        }
        Ok(stepped)
    }

    fn fill_telemetry(&self, out: &mut [f32; TELEMETRY_LEN]) {
        let board = self.runner.board();
        let hist = &board.history;

        let recent_count = hist.len().min(30);
        let avg_fps = if recent_count > 0 {
            let avg_ms: f64 = hist
                .iter()
                .rev()
                .take(recent_count)
                .map(|m| m.frame_time_ms)
                .sum::<f64>()
                / recent_count as f64;
            if avg_ms > 0.001 {
                1000.0 / avg_ms
            } else {
                60.0
            }
        } else {
            self.last_metrics
                .as_ref()
                .map(|m| m.instant_fps)
                .unwrap_or(60.0)
        };

        let recent_tears: u32 = hist.iter().rev().take(60).map(|m| m.tearing_events).sum();

        let (
            instant_fps,
            frame_time_ms,
            cpu_time_ms,
            qspi_dma_ms,
            dma_stall_ms,
            te_wait_ms,
            i2c_ms,
            tearing_events,
            sram_used_kb,
            psram_used_kb,
            psram_hit_pct,
            power_mw,
            f64_cycles,
            total_cycles,
            frame_index,
        ) = if let Some(m) = &self.last_metrics {
            let psram_total = m.psram_hits + m.psram_misses;
            let hit_pct = if psram_total > 0 {
                (m.psram_hits as f64 / psram_total as f64) * 100.0
            } else {
                100.0
            };
            (
                m.instant_fps as f32,
                m.frame_time_ms as f32,
                m.cpu_time_ms as f32,
                m.qspi_dma_ms as f32,
                m.dma_stall_ms as f32,
                m.te_wait_ms as f32,
                m.i2c_ms as f32,
                m.tearing_events as f32,
                (m.sram_used_bytes as f32) / 1024.0,
                (m.psram_used_bytes as f32) / 1024.0,
                hit_pct as f32,
                m.power_mw as f32,
                m.cycles.f64_softfloat_cycles as f32,
                m.total_cycles as f32,
                m.frame_index as f32,
            )
        } else {
            (
                60.0,
                16.67,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                (board.total_sram_used_bytes() as f32) / 1024.0,
                (board.psram.bump_offset as f32) / 1024.0,
                100.0,
                180.0,
                0.0,
                0.0,
                board.frame_index as f32,
            )
        };

        let imu = board.imu.sample();
        out[0] = avg_fps as f32;
        out[1] = instant_fps;
        out[2] = frame_time_ms;
        out[3] = cpu_time_ms;
        out[4] = qspi_dma_ms;
        out[5] = dma_stall_ms;
        out[6] = te_wait_ms;
        out[7] = i2c_ms;
        out[8] = tearing_events;
        out[9] = recent_tears as f32;
        out[10] = board
            .display
            .last_tear_row
            .map(|r| r as f32)
            .unwrap_or(-1.0);
        out[11] = sram_used_kb;
        out[12] = psram_used_kb;
        out[13] = psram_hit_pct;
        out[14] = power_mw;
        out[15] = f64_cycles;
        out[16] = total_cycles;
        out[17] = imu.ax;
        out[18] = imu.ay;
        out[19] = imu.az;
        out[20] = board.imu.pitch_deg;
        out[21] = board.imu.roll_deg;
        out[22] = board.display.brightness as f32;
        out[23] = frame_index;
        out[24] = imu.gx;
        out[25] = imu.gy;
        out[26] = imu.gz;
    }
}

fn with_session<R, F: FnOnce(&mut SimSession) -> R>(handle: jlong, f: F) -> Option<R> {
    if handle <= 0 {
        return None;
    }
    let session = {
        let map = session_registry().lock().ok()?;
        map.get(&handle).cloned()?
    };
    let mut guard = session.lock().ok()?;
    Some(f(&mut guard))
}

fn make_android_http_fetcher(env: &mut JNIEnv, class: &JClass) -> Option<HttpFetcher> {
    let jvm = env.get_java_vm().ok()?;
    let class_ref: GlobalRef = env.new_global_ref(class).ok()?;

    Some(Arc::new(move |url: &str| -> HttpCompleted {
        let Ok(mut env) = jvm.attach_current_thread() else {
            return HttpCompleted {
                ok: false,
                http_code: 0,
                body: Vec::new(),
            };
        };
        let Ok(jurl) = env.new_string(url) else {
            return HttpCompleted {
                ok: false,
                http_code: 0,
                body: Vec::new(),
            };
        };
        let jclass: &JClass = class_ref.as_obj().into();
        let res = env.call_static_method(
            jclass,
            "hostHttpGet",
            "(Ljava/lang/String;)[B",
            &[JValue::Object(&jurl)],
        );
        let Ok(val) = res else {
            let _ = env.exception_clear();
            return HttpCompleted {
                ok: false,
                http_code: 0,
                body: Vec::new(),
            };
        };
        let Ok(obj) = val.l() else {
            return HttpCompleted {
                ok: false,
                http_code: 0,
                body: Vec::new(),
            };
        };
        if obj.is_null() {
            return HttpCompleted {
                ok: false,
                http_code: 0,
                body: Vec::new(),
            };
        }
        let arr: JByteArray = obj.into();
        let Ok(raw) = env.convert_byte_array(arr) else {
            return HttpCompleted {
                ok: false,
                http_code: 0,
                body: Vec::new(),
            };
        };
        if raw.len() < 2 {
            return HttpCompleted {
                ok: false,
                http_code: 0,
                body: Vec::new(),
            };
        }
        let code = u16::from_be_bytes([raw[0], raw[1]]);
        let body = raw[2..].to_vec();
        HttpCompleted {
            ok: code > 0,
            http_code: code,
            body,
        }
    }))
}

fn to_jstring(env: &JNIEnv, s: &str) -> jstring {
    env.new_string(s)
        .map(|js| js.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeCreate(
    mut env: JNIEnv,
    class: JClass,
    qspi_mhz: jint,
    wifi: jboolean,
    ble: jboolean,
    dual_core: jboolean,
    utc_offset_sec: jint,
) -> jlong {
    let cfg = SocConfig {
        qspi_clock_mhz: if qspi_mhz == 40 { 40 } else { 80 },
        dual_core_enabled: dual_core == JNI_TRUE,
        wifi_enabled_default: wifi == JNI_TRUE,
        ble_enabled_default: ble == JNI_TRUE,
        ..Default::default()
    };
    let fetcher = make_android_http_fetcher(&mut env, &class);
    let session = Arc::new(Mutex::new(SimSession::new(cfg, utc_offset_sec, fetcher)));
    let id = next_session_id();
    if let Ok(mut map) = session_registry().lock() {
        map.insert(id, session);
        id
    } else {
        0
    }
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeDestroy(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    if handle > 0 {
        if let Ok(mut map) = session_registry().lock() {
            map.remove(&handle);
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeLoadWasm(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    wasm_bytes: JByteArray,
) -> jstring {
    match env.get_array_length(&wasm_bytes) {
        Ok(len) if len < 0 || (len as usize) > MAX_WASM_MODULE_BYTES => {
            return to_jstring(
                &env,
                &format!(
                    "WASM module exceeds {} MiB limit",
                    MAX_WASM_MODULE_BYTES / (1024 * 1024)
                ),
            );
        }
        Err(e) => return to_jstring(&env, &format!("Failed to inspect WASM array: {e}")),
        _ => {}
    }
    let bytes = match env.convert_byte_array(wasm_bytes) {
        Ok(b) => b,
        Err(e) => return to_jstring(&env, &format!("Failed to read WASM bytes: {e}")),
    };
    let result = with_session(handle, |s| s.load_wasm(bytes));
    match result {
        Some(Ok(())) => to_jstring(&env, ""),
        Some(Err(err)) => {
            let _ = with_session(handle, |s| s.last_error = err.clone());
            to_jstring(&env, &err)
        }
        None => to_jstring(&env, "Invalid simulator handle"),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeLoadNativeStarter(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    let _ = with_session(handle, |s| s.load_native_starter());
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeReload(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jstring {
    match with_session(handle, |s| s.reload()) {
        Some(Ok(())) => to_jstring(&env, ""),
        Some(Err(err)) => {
            let _ = with_session(handle, |s| s.last_error = err.clone());
            to_jstring(&env, &err)
        }
        None => to_jstring(&env, "Invalid simulator handle"),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeStepTick(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    dt_sec: jfloat,
    realtime_pacing: jboolean,
    pixel_buf: JObject,
    out_telemetry: JFloatArray,
) -> jint {
    let mut telemetry = [0.0f32; TELEMETRY_LEN];
    let mut stepped = -1i32;

    let buf_ptr_len = if !pixel_buf.is_null() {
        let jbb = (&pixel_buf).into();
        match (
            env.get_direct_buffer_address(jbb),
            env.get_direct_buffer_capacity(jbb),
        ) {
            (Ok(ptr), Ok(cap)) if !ptr.is_null() && cap >= PIXEL_BUFFER_BYTES => Some((ptr, cap)),
            _ => None,
        }
    } else {
        None
    };

    let _ = with_session(handle, |s| {
        match s.step_tick(dt_sec, realtime_pacing == JNI_TRUE) {
            Ok(n) => {
                stepped = n;
                // Only copy the 868 KB RGBA framebuffer when at least one new frame rendered!
                if n > 0 {
                    if let Some((ptr, _cap)) = buf_ptr_len {
                        let src = &s.runner.board().display.presented_rgba;
                        if src.len() >= PIXEL_BUFFER_BYTES {
                            // SAFETY: Direct ByteBuffer is verified non-null and >= PIXEL_BUFFER_BYTES.
                            let dst =
                                unsafe { std::slice::from_raw_parts_mut(ptr, PIXEL_BUFFER_BYTES) };
                            dst.copy_from_slice(&src[..PIXEL_BUFFER_BYTES]);
                        }
                    }
                }
                s.fill_telemetry(&mut telemetry);
            }
            Err(err) => {
                s.last_error = err;
                stepped = -1;
            }
        }
    });

    if !out_telemetry.is_null() {
        let _ = env.set_float_array_region(out_telemetry, 0, &telemetry);
    }

    stepped
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeSetTouch(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    count: jint,
    x0: jint,
    y0: jint,
    id0: jint,
    x1: jint,
    y1: jint,
    id1: jint,
) {
    let max_x = (DISPLAY_WIDTH - 1) as i32;
    let max_y = (DISPLAY_HEIGHT - 1) as i32;
    let clamped_count = count.clamp(0, 2) as u8;
    let mut state = TouchState {
        count: clamped_count,
        points: [TouchPoint::default(); 2],
    };
    if clamped_count >= 1 {
        state.points[0] = TouchPoint {
            active: true,
            id: (id0 & 0xFF) as u8,
            x: x0.clamp(0, max_x) as u16,
            y: y0.clamp(0, max_y) as u16,
        };
    }
    if clamped_count >= 2 {
        state.points[1] = TouchPoint {
            active: true,
            id: (id1 & 0xFF) as u8,
            x: x1.clamp(0, max_x) as u16,
            y: y1.clamp(0, max_y) as u16,
        };
    }
    let _ = with_session(handle, |s| {
        s.runner.board_mut().touch = state;
    });
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeSetButtons(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    boot_pressed: jboolean,
    pwr_pressed: jboolean,
) {
    let boot = boot_pressed == JNI_TRUE;
    let pwr = pwr_pressed == JNI_TRUE;
    let _ = with_session(handle, |s| {
        let btns = &mut s.runner.board_mut().buttons;
        if boot && !btns.boot_pressed {
            btns.boot_just_pressed = true;
        }
        if pwr && !btns.pwr_pressed {
            btns.pwr_just_pressed = true;
        }
        btns.boot_pressed = boot;
        btns.pwr_pressed = pwr;
    });
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeSetExternalImu(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    ax_g: jfloat,
    ay_g: jfloat,
    az_g: jfloat,
    gx_dps: jfloat,
    gy_dps: jfloat,
    gz_dps: jfloat,
    temp_c: jfloat,
) {
    let sample = ImuSample {
        ax: ax_g,
        ay: ay_g,
        az: az_g,
        gx: gx_dps,
        gy: gy_dps,
        gz: gz_dps,
        temp_c,
    };
    let _ = with_session(handle, |s| {
        s.last_external_imu = Some(sample);
        s.runner.board_mut().imu.set_external_sample(sample);
    });
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeClearExternalImu(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    let _ = with_session(handle, |s| {
        s.last_external_imu = None;
        s.runner.board_mut().imu.clear_external_sample();
    });
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeApplyVirtualImuDrag(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    dx: jfloat,
    dy: jfloat,
    dt_sec: jfloat,
) {
    let _ = with_session(handle, |s| {
        s.last_external_imu = None;
        let imu = &mut s.runner.board_mut().imu;
        imu.clear_external_sample();
        imu.apply_3d_drag(dx, dy, 0.0, dt_sec);
    });
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeTriggerShake(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    let _ = with_session(handle, |s| {
        s.runner.board_mut().imu.trigger_shake();
    });
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeTriggerWristRaise(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    let _ = with_session(handle, |s| {
        s.runner.board_mut().imu.trigger_wrist_raise();
    });
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeResetImuFlat(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    let _ = with_session(handle, |s| {
        s.last_external_imu = None;
        s.runner.board_mut().imu.reset_flat();
    });
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeSetBattery(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    pct: jint,
    charging: jboolean,
    vbus: jboolean,
) {
    let pct_u8 = pct.clamp(0, 100) as u8;
    let chg = charging == JNI_TRUE;
    let vb = vbus == JNI_TRUE;
    let _ = with_session(handle, |s| {
        s.battery_pct = pct_u8;
        s.charging = chg;
        s.vbus_present = vb;
        let board = s.runner.board_mut();
        board.battery_pct = pct_u8;
        board.charging = chg;
        board.vbus_present = vb;
    });
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeSetUtcOffset(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    utc_offset_sec: jint,
) {
    let _ = with_session(handle, |s| {
        s.utc_offset_sec = utc_offset_sec;
        s.runner.board_mut().rtc_utc_offset_sec = utc_offset_sec;
    });
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeSetHardwareConfig(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    qspi_mhz: jint,
    wifi: jboolean,
    ble: jboolean,
    dual_core: jboolean,
) {
    use waveshare_175c_hal::BoardHal;
    let qspi = if qspi_mhz == 40 { 40 } else { 80 };
    let wifi_on = wifi == JNI_TRUE;
    let ble_on = ble == JNI_TRUE;
    let dual = dual_core == JNI_TRUE;

    let _ = with_session(handle, |s| {
        let board = s.runner.board_mut();
        board.config.qspi_clock_mhz = qspi;
        board.display.qspi_clock_mhz = qspi;
        board.config.dual_core_enabled = dual;
        if board.radio.wifi_enabled != wifi_on {
            board.wifi_set_enabled(wifi_on);
        }
        if board.radio.ble_enabled != ble_on {
            board.ble_set_enabled(ble_on);
        }
    });
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeInjectBleRx(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
    message: JString,
) {
    let Ok(text) = env.get_string(&message) else {
        return;
    };
    let text_str: String = text.into();
    let _ = with_session(handle, |s| {
        s.runner.board_mut().inject_ble_rx(text_str.as_bytes());
    });
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeGetDebugLabel(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jstring {
    let label = with_session(handle, |s| s.runner.board().debug_label.clone()).unwrap_or_default();
    to_jstring(&env, &label)
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeGetModeName(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jstring {
    let name = with_session(handle, |s| s.runner.mode_name()).unwrap_or("Disconnected");
    to_jstring(&env, name)
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeGetSerialLog(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    max_lines: jint,
) -> jstring {
    let cap = max_lines.clamp(1, 256) as usize;
    let joined = with_session(handle, |s| {
        let log = &s.runner.board().serial_log;
        let skip = log.len().saturating_sub(cap);
        log.iter()
            .skip(skip)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    })
    .unwrap_or_default();
    to_jstring(&env, &joined)
}

#[no_mangle]
pub extern "system" fn Java_com_espsim_android_NativeSim_nativeGetLastError(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jstring {
    let err = with_session(handle, |s| s.last_error.clone()).unwrap_or_default();
    to_jstring(&env, &err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_session_steps_and_reports_telemetry() {
        let mut session = SimSession::new(SocConfig::default(), 3600, None);
        session
            .runner
            .board_mut()
            .imu
            .set_external_sample(ImuSample {
                ax: -0.5,
                ay: 0.25,
                az: 0.83,
                gx: 5.0,
                gy: -3.0,
                gz: 10.0,
                temp_c: 30.0,
            });
        let stepped = session.step_tick(1.0 / 60.0, false).expect("step ok");
        assert_eq!(stepped, 1);

        let mut tel = [0.0f32; TELEMETRY_LEN];
        session.fill_telemetry(&mut tel);
        assert!(tel[0] > 1.0, "expected valid avg_fps, got {}", tel[0]);
        assert!((tel[17] - (-0.5)).abs() < 1e-4);
        assert!((tel[18] - 0.25).abs() < 1e-4);
        assert_eq!(
            session.runner.board().display.presented_rgba.len(),
            PIXEL_BUFFER_BYTES
        );
    }
}
