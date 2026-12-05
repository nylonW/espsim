#![cfg_attr(not(feature = "std"), no_std)]

//! Portable `#![no_std]` Starter Rust OS for **Waveshare ESP32-S3-Touch-AMOLED-1.75C**.
//!
//! Demonstrates BOTH optimal 60 FPS embedded rendering AND authentic hardware bottlenecks:
//! - **Scene 0 (`OS_60FPS_WATCH`)**: Ping-pong Internal SRAM strip buffers + async QSPI DMA +
//!   circular clipping + fixed-point/f32 math + live 3D IMU horizon bubble + touch ripple -> **Locked 60 FPS!**
//! - **Scene 1 (`STRESS_F64_PLASMA`)**: Heavy `f64` soft-float math per pixel (ESP32-S3 has NO f64 FPU) -> **Real lag (~10–18 FPS)!**
//! - **Scene 2 (`STRESS_PSRAM_THRASH`)**: Column-major access to 8 MB Octal PSRAM thrashing the 32 KB DCache -> **Real cache-miss stutter!**
//! - **Scene 3 (`STRESS_TEARING`)**: Unsynced full-screen QSPI sweep with TE disabled -> **Real AMOLED horizontal screen tearing!**
//!
//! Swipe left/right on the circular screen, tap the bottom pill, or press **BOOT** to switch scenes.

pub mod font;

use font::{fmt_2d, fmt_u32, glyph_5x7};
use waveshare_175c_hal::color::{blend_rgb565_5bit, circle_row_span_even, rgb565};
use waveshare_175c_hal::hw::{
    DISPLAY_HEIGHT, DISPLAY_RADIUS, DISPLAY_WIDTH, FRAMEBUFFER_RGB565_BYTES,
};
use waveshare_175c_hal::types::*;
use waveshare_175c_hal::{BoardHal, WaveshareOs};

/// Strip height for ping-pong Internal SRAM DMA buffers (must be even for CO5300!).
/// 2 × (466 × 32 × 2) = 59,648 bytes — leaves plenty of 512 KB Internal SRAM even with Wi-Fi + BLE!
const STRIP_H: usize = 32;
const STRIP_BYTES: usize = (DISPLAY_WIDTH as usize) * STRIP_H * 2;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Scene {
    Watch60Fps = 0,
    StressF64 = 1,
    StressPsramThrash = 2,
    StressTearing = 3,
}

impl Scene {
    pub fn next(self) -> Self {
        match self {
            Scene::Watch60Fps => Scene::StressF64,
            Scene::StressF64 => Scene::StressPsramThrash,
            Scene::StressPsramThrash => Scene::StressTearing,
            Scene::StressTearing => Scene::Watch60Fps,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Scene::Watch60Fps => Scene::StressTearing,
            Scene::StressF64 => Scene::Watch60Fps,
            Scene::StressPsramThrash => Scene::StressF64,
            Scene::StressTearing => Scene::StressPsramThrash,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Scene::Watch60Fps => "0: 60FPS Watch OS (Strip-DMA + IMU)",
            Scene::StressF64 => "1: STRESS f64 Soft-Float Lag",
            Scene::StressPsramThrash => "2: STRESS PSRAM 32KB Cache Thrash",
            Scene::StressTearing => "3: STRESS Unsynced TE Tearing",
        }
    }
}

pub struct StarterOs {
    /// Two ping-pong Internal SRAM DMA strip buffers (~59.6 KB total).
    strips: [[u8; STRIP_BYTES]; 2],
    scene: Scene,
    frame_count: u32,
    prev_time_us: u64,
    smoothed_fps_x10: u32,

    // Cached low-frequency peripheral telemetry (avoid wasting I2C bandwidth every frame!)
    cached_rtc: RtcDateTime,
    cached_pmic: PmicStatus,
    cached_imu: ImuSample,

    // Touch gesture tracking (swipe left/right + ripple feedback)
    touch_was_down: bool,
    touch_start_x: i32,
    touch_start_y: i32,
    touch_last_x: i32,
    touch_last_y: i32,
    ripple_x: i32,
    ripple_y: i32,
    ripple_radius: i32,

    // Smoothed 3D IMU bubble coordinates (pixel offset from center)
    bubble_x: f32,
    bubble_y: f32,

    // Optional PSRAM framebuffer address (allocated once for StressPsramThrash)
    psram_fb_addr: Option<u32>,
    // Last BLE message indicator
    ble_rx_count: u32,
}

impl StarterOs {
    pub const fn new() -> Self {
        Self {
            strips: [[0u8; STRIP_BYTES]; 2],
            scene: Scene::Watch60Fps,
            frame_count: 0,
            prev_time_us: 0,
            smoothed_fps_x10: 600,
            cached_rtc: RtcDateTime {
                year: 2026,
                month: 12,
                day: 5,
                hour: 12,
                minute: 0,
                second: 0,
            },
            cached_pmic: PmicStatus {
                battery_mv: 4050,
                battery_pct: 86,
                charging: true,
                vbus_present: true,
                power_mw: 210,
            },
            cached_imu: ImuSample {
                ax: 0.0,
                ay: 0.0,
                az: 1.0,
                gx: 0.0,
                gy: 0.0,
                gz: 0.0,
                temp_c: 31.0,
            },
            touch_was_down: false,
            touch_start_x: 0,
            touch_start_y: 0,
            touch_last_x: 0,
            touch_last_y: 0,
            ripple_x: 233,
            ripple_y: 233,
            ripple_radius: 0,
            bubble_x: 0.0,
            bubble_y: 0.0,
            psram_fb_addr: None,
            ble_rx_count: 0,
        }
    }

    fn switch_scene(&mut self, hal: &mut dyn BoardHal, next: Scene) {
        self.scene = next;
        hal.set_debug_label(next.label());
        hal.log_str(next.label());
        // Enable TE VSync for all scenes EXCEPT the tearing stress test
        hal.display_set_te_enabled(next != Scene::StressTearing);
    }

    fn handle_inputs(&mut self, hal: &mut dyn BoardHal) {
        let btns = hal.buttons_read();
        if btns.boot_just_pressed {
            let next = self.scene.next();
            self.switch_scene(hal, next);
        }

        let touch = hal.touch_read();
        if let Some(pt) = touch.primary() {
            let tx = pt.x as i32;
            let ty = pt.y as i32;
            if !self.touch_was_down {
                self.touch_was_down = true;
                self.touch_start_x = tx;
                self.touch_start_y = ty;
                self.ripple_x = tx;
                self.ripple_y = ty;
                self.ripple_radius = 6;
            }
            self.touch_last_x = tx;
            self.touch_last_y = ty;
        } else if self.touch_was_down {
            self.touch_was_down = false;
            let dx = self.touch_last_x - self.touch_start_x;
            let dy = self.touch_last_y - self.touch_start_y;
            if dx < -55 && dx.abs() > dy.abs() {
                let next = self.scene.next();
                self.switch_scene(hal, next);
            } else if dx > 55 && dx.abs() > dy.abs() {
                let prev = self.scene.prev();
                self.switch_scene(hal, prev);
            } else if dx.abs() < 24 && dy.abs() < 24 && self.touch_start_y > 385 {
                // Tap on bottom scene pill switches scene
                let next = self.scene.next();
                self.switch_scene(hal, next);
            }
        }

        // Poll QMI8658 IMU every frame for silky 60fps 3D motion response
        self.cached_imu = hal.imu_read();
        // Smoothly project 3D gravity vector onto the circular watch face
        let target_bx = (-self.cached_imu.ax * 135.0).clamp(-130.0, 130.0);
        let target_by = (self.cached_imu.ay * 135.0).clamp(-130.0, 130.0);
        self.bubble_x += (target_bx - self.bubble_x) * 0.25;
        self.bubble_y += (target_by - self.bubble_y) * 0.25;

        // Poll RTC & PMIC at ~2 Hz (every 30 frames) to avoid wasting 400 kHz I2C bus time!
        if self.frame_count.is_multiple_of(30) {
            self.cached_rtc = hal.rtc_read();
            self.cached_pmic = hal.pmic_read();
        }

        // Drain any incoming BLE notifications from paired phone
        let mut rx_buf = [0u8; 32];
        let n = hal.ble_poll_rx(&mut rx_buf);
        if n > 0 {
            self.ble_rx_count += 1;
            hal.log_str("[OS] Received BLE GATT message from paired phone");
        }
    }

    // ────────────────────────────────────────────────────────────────────────
    // SCENE 0: Optimized 60 FPS Watch OS (Ping-Pong Strip DMA + Circular Clip)
    // ────────────────────────────────────────────────────────────────────────
    fn render_watch_60fps(&mut self, hal: &mut dyn BoardHal) {
        // Wait for CO5300 TE rising edge (60 Hz VSync) -> zero screen tearing!
        hal.display_wait_te();

        let cx = DISPLAY_RADIUS as i32;
        let cy = DISPLAY_RADIUS as i32;
        let bx = cx + self.bubble_x as i32;
        let by = cy + self.bubble_y as i32;

        // Precompute colors (deep AMOLED black saves real mW power!)
        let bg_col = rgb565(4, 7, 14);
        let ring_outer_col = rgb565(26, 48, 82);
        let accent_cyan = rgb565(0, 224, 255);
        let accent_amber = rgb565(255, 184, 48);
        let accent_green = rgb565(56, 232, 132);
        let bubble_col = rgb565(0, 195, 255);
        let bubble_core = rgb565(220, 250, 255);
        let text_white = rgb565(242, 246, 255);
        let text_dim = rgb565(130, 152, 182);
        let pill_bg = rgb565(18, 28, 46);

        // Sweeping 60 FPS ring angle indicator (0..359)
        let sweep_phase = (self.frame_count * 6) % 360;
        let sweep_y_marker = 233 + (((sweep_phase as i32) - 180) * 190) / 180;

        // Prepare strings on stack (zero heap allocation!)
        let h2 = fmt_2d(self.cached_rtc.hour);
        let m2 = fmt_2d(self.cached_rtc.minute);
        let s2 = fmt_2d(self.cached_rtc.second);
        let time_str = [h2[0], h2[1], b':', m2[0], m2[1], b':', s2[0], s2[1]];

        let mut fps_num_buf = [0u8; 12];
        let fps_whole = self.smoothed_fps_x10 / 10;
        let fps_digits = fmt_u32(fps_whole, &mut fps_num_buf);

        let mut bat_buf = [0u8; 12];
        let bat_digits = fmt_u32(self.cached_pmic.battery_pct as u32, &mut bat_buf);

        let wifi_on = hal.wifi_status().state != WifiState::Off;
        let ble_on = hal.ble_status().state != BleState::Off;

        let mut strip_idx = 0usize;
        let mut y0: u16 = 0;
        let bg_be = bg_col.to_be_bytes();
        let bg_pair_u32 = u32::from_ne_bytes([bg_be[0], bg_be[1], bg_be[0], bg_be[1]]);
        let inner_ring_col = rgb565(16, 26, 44);
        let cross_col = rgb565(22, 34, 52);

        while y0 < DISPLAY_HEIGHT {
            let h = (DISPLAY_HEIGHT - y0).min(STRIP_H as u16);
            // Compute tight circular horizontal bounding box for this 32-row strip!
            let (mut min_x, mut max_x) = (DISPLAY_WIDTH, 0u16);
            for dy in 0..h {
                let (lx0, lx1) = circle_row_span_even(y0 + dy);
                if lx0 < min_x {
                    min_x = lx0;
                }
                if lx1 > max_x {
                    max_x = lx1;
                }
            }
            if max_x <= min_x {
                y0 += h;
                continue;
            }
            let w = max_x - min_x;
            let byte_len = (w as usize) * (h as usize) * 2;
            let buf = &mut self.strips[strip_idx];

            // 1. Ultra-fast 32-bit word background clear (~1.5 cycles/pixel!)
            let (prefix, words, suffix) = unsafe { buf[..byte_len].align_to_mut::<u32>() };
            for b in prefix.as_chunks_mut::<2>().0 {
                b[0] = bg_be[0];
                b[1] = bg_be[1];
            }
            for word in words.iter_mut() {
                *word = bg_pair_u32;
            }
            for b in suffix.as_chunks_mut::<2>().0 {
                b[0] = bg_be[0];
                b[1] = bg_be[1];
            }

            // 2. Outer AMOLED bezel ring + inner accent ring (O(rows), NOT O(width*height)!)
            for local_y in 0..h {
                let y = y0 + local_y;
                let (rx0, rx1) = circle_row_span_even(y);
                let row_off = (local_y as usize) * (w as usize) * 2;
                let yi = y as i32;
                let dy = yi - cy;

                if dy.abs() >= 224 {
                    // Top/bottom ring cap
                    fill_span_rgb565(buf, row_off, min_x, w, rx0, rx1, ring_outer_col);
                } else {
                    // Left & right ring arcs (~8px thick)
                    let left_end = (rx0 + 8).min(rx1);
                    let right_start = rx1.saturating_sub(8).max(rx0);
                    fill_span_rgb565(buf, row_off, min_x, w, rx0, left_end, ring_outer_col);
                    let right_col = if (yi - sweep_y_marker).abs() < 28 {
                        accent_cyan
                    } else {
                        ring_outer_col
                    };
                    fill_span_rgb565(buf, row_off, min_x, w, right_start, rx1, right_col);
                }

                // Thin inner concentric ring (r = 187)
                let dy2 = dy * dy;
                if dy2 < 187 * 187 {
                    let ix = waveshare_175c_hal::color::isqrt_u32((187 * 187 - dy2) as u32) as i32;
                    put_px_in_row(buf, row_off, min_x, w, cx - ix, inner_ring_col);
                    put_px_in_row(buf, row_off, min_x, w, cx - ix + 1, inner_ring_col);
                    put_px_in_row(buf, row_off, min_x, w, cx + ix, inner_ring_col);
                    put_px_in_row(buf, row_off, min_x, w, cx + ix - 1, inner_ring_col);
                }

                // Subtle 3D IMU spirit-level crosshair
                if dy.abs() < 90 {
                    put_px_in_row(buf, row_off, min_x, w, cx, cross_col);
                }
                if yi == cy {
                    fill_span_rgb565(
                        buf,
                        row_off,
                        min_x,
                        w,
                        (cx - 90) as u16,
                        (cx + 90) as u16,
                        cross_col,
                    );
                }

                // Bottom scene switcher pill (only rows 392..=426)
                if (392..=426).contains(&yi) {
                    fill_span_rgb565(buf, row_off, min_x, w, 134, 332, pill_bg);
                }
            }

            // 3. Bounding-box clipped 3D IMU floating bubble (~2,000 px instead of 190,000!)
            draw_filled_bubble_in_strip(
                buf,
                min_x,
                y0,
                w,
                h,
                bx,
                by,
                bubble_col,
                bubble_core,
                accent_cyan,
            );

            // 4. Bounding-box clipped touch ripple ring
            if self.ripple_radius > 0 && self.ripple_radius < 72 {
                draw_ring_in_strip(
                    buf,
                    min_x,
                    y0,
                    w,
                    h,
                    self.ripple_x,
                    self.ripple_y,
                    self.ripple_radius,
                    accent_amber,
                );
            }

            // Crisp text overlays inside the current strip
            // Top status bar: BAT / WIFI / BLE
            draw_text_in_strip(buf, min_x, y0, w, h, 148, 56, b"BAT ", 2, text_dim);
            draw_text_in_strip(buf, min_x, y0, w, h, 196, 56, bat_digits, 2, accent_green);
            draw_text_in_strip(buf, min_x, y0, w, h, 224, 56, b"%", 2, accent_green);
            draw_text_in_strip(
                buf,
                min_x,
                y0,
                w,
                h,
                252,
                56,
                if wifi_on { b"WF" } else { b"--" },
                2,
                if wifi_on { accent_cyan } else { text_dim },
            );
            draw_text_in_strip(
                buf,
                min_x,
                y0,
                w,
                h,
                286,
                56,
                if ble_on { b"BT" } else { b"--" },
                2,
                if ble_on { accent_amber } else { text_dim },
            );

            // Center large digital watch clock (scale 6 -> 36px wide per char)
            draw_text_in_strip(buf, min_x, y0, w, h, 92, 168, &time_str, 6, text_white);

            // Live FPS badge
            draw_text_in_strip(buf, min_x, y0, w, h, 162, 232, b"FPS ", 3, text_dim);
            let fps_col = if fps_whole >= 56 {
                accent_green
            } else if fps_whole >= 28 {
                accent_amber
            } else {
                rgb565(255, 70, 70)
            };
            draw_text_in_strip(buf, min_x, y0, w, h, 238, 232, fps_digits, 3, fps_col);

            // Live IMU hint
            draw_text_in_strip(
                buf,
                min_x,
                y0,
                w,
                h,
                128,
                306,
                b"TILT IN 3D FOR IMU",
                2,
                text_dim,
            );
            draw_text_in_strip(
                buf,
                min_x,
                y0,
                w,
                h,
                146,
                402,
                b"NEXT SCENE >",
                2,
                accent_cyan,
            );

            // Stream this strip over QSPI using ASYNC DMA from Internal SRAM!
            // While GDMA transfers strip `strip_idx`, Core 0 immediately renders strip `1 - strip_idx`!
            hal.display_flush_rect(
                min_x,
                y0,
                w,
                h,
                &buf[..byte_len],
                MemoryRegion::InternalSram,
                true,
            );

            strip_idx ^= 1;
            y0 += h;
        }

        // Wait for final strip DMA to finish cleanly
        hal.display_wait_dma_done();

        if self.ripple_radius > 0 {
            self.ripple_radius += 5;
            if self.ripple_radius >= 72 {
                self.ripple_radius = 0;
            }
        }
    }

    // ────────────────────────────────────────────────────────────────────────
    // SCENE 1: STRESS TEST — Soft-Float `f64` Heavy Shader (NO f64 FPU on S3!)
    // ────────────────────────────────────────────────────────────────────────
    fn render_stress_f64(&mut self, hal: &mut dyn BoardHal) {
        hal.display_wait_te();

        let t = (self.frame_count as f64) * 0.08;
        let buf = &mut self.strips[0];

        let mut y0: u16 = 0;
        while y0 < DISPLAY_HEIGHT {
            let h = (DISPLAY_HEIGHT - y0).min(STRIP_H as u16);
            let w = DISPLAY_WIDTH;

            for local_y in 0..h {
                let y = (y0 + local_y) as f64;
                let ny = (y - 233.0) / 233.0;
                let row_off = (local_y as usize) * (w as usize) * 2;
                for x_u in 0..w {
                    let x = x_u as f64;
                    let nx = (x - 233.0) / 233.0;
                    // Deliberately expensive f64 math + divisions per pixel!
                    // On ESP32-S3 every f64 op runs in software (~50-115 cycles each!)
                    let d = (nx * nx + ny * ny) + 0.001;
                    let inv = 1.0 / (d + 0.25);
                    let wave = (nx * core::f64::consts::TAU + t)
                        * (ny * core::f64::consts::TAU - t)
                        + inv * 0.45;
                    let r = (((wave * 110.0) as i32).abs() & 0xFF) as u8;
                    let g = (((inv * 95.0 + t * 25.0) as i32).abs() & 0xFF) as u8;
                    let b = ((((nx - ny) * 180.0) as i32).abs() & 0xFF) as u8;
                    let col = rgb565(r, g, b).to_be_bytes();
                    let p = row_off + (x_u as usize) * 2;
                    buf[p] = col[0];
                    buf[p + 1] = col[1];
                }
            }

            draw_text_in_strip(
                buf,
                0,
                y0,
                w,
                h,
                86,
                170,
                b"STRESS: F64 MATH",
                3,
                rgb565(255, 255, 255),
            );
            draw_text_in_strip(
                buf,
                0,
                y0,
                w,
                h,
                98,
                224,
                b"NO F64 FPU ON S3!",
                2,
                rgb565(255, 220, 80),
            );
            draw_text_in_strip(
                buf,
                0,
                y0,
                w,
                h,
                146,
                402,
                b"NEXT SCENE >",
                2,
                rgb565(255, 255, 255),
            );

            let byte_len = (w as usize) * (h as usize) * 2;
            hal.display_flush_rect(
                0,
                y0,
                w,
                h,
                &buf[..byte_len],
                MemoryRegion::InternalSram,
                false,
            );
            y0 += h;
        }
    }

    // ────────────────────────────────────────────────────────────────────────
    // SCENE 2: STRESS TEST — Octal PSRAM Column-Major 32KB DCache Thrash!
    // ────────────────────────────────────────────────────────────────────────
    fn render_stress_psram_thrash(&mut self, hal: &mut dyn BoardHal) {
        hal.display_wait_te();

        let fb_addr = match self.psram_fb_addr {
            Some(a) => a,
            None => {
                let a = hal
                    .psram_alloc(FRAMEBUFFER_RGB565_BYTES as u32)
                    .unwrap_or(0);
                self.psram_fb_addr = Some(a);
                a
            }
        };

        let shift = (self.frame_count * 4) as u16;
        // TERRIBLE memory access pattern: column-major stride = 932 bytes per step!
        // Every single pixel jumps to a brand new 32-byte cache line -> destroys 32 KB DCache!
        for x in (0..DISPLAY_WIDTH as u32).step_by(2) {
            for y in (0..DISPLAY_HEIGHT as u32).step_by(2) {
                let idx = (y * (DISPLAY_WIDTH as u32) + x) * 2;
                let r = ((x + shift as u32) & 0xFF) as u8;
                let g = ((y * 2) & 0xFF) as u8;
                let b = (((x ^ y) + shift as u32) & 0xFF) as u8;
                let col = rgb565(r, g, b);
                hal.psram_write_u16(fb_addr + idx, col);
            }
        }

        // Flush directly from PSRAM over QSPI (blocking)
        hal.display_flush_rect_from_psram(0, 0, DISPLAY_WIDTH, DISPLAY_HEIGHT, fb_addr, false);

        // Stamp banner over center strip
        let buf = &mut self.strips[0];
        let w = DISPLAY_WIDTH;
        let h = STRIP_H as u16;
        for px in buf[..(w as usize * h as usize * 2)].as_chunks_mut::<2>().0 {
            let c = rgb565(30, 12, 16).to_be_bytes();
            px[0] = c[0];
            px[1] = c[1];
        }
        draw_text_in_strip(
            buf,
            0,
            210,
            w,
            h,
            56,
            216,
            b"PSRAM DCACHE THRASH!",
            3,
            rgb565(255, 90, 90),
        );
        hal.display_flush_rect(
            0,
            210,
            w,
            h,
            &buf[..(w as usize * h as usize * 2)],
            MemoryRegion::InternalSram,
            false,
        );
    }

    // ────────────────────────────────────────────────────────────────────────
    // SCENE 3: STRESS TEST — Unsynced Full-Screen Sweep (Real CO5300 Tearing!)
    // ────────────────────────────────────────────────────────────────────────
    fn render_stress_tearing(&mut self, hal: &mut dyn BoardHal) {
        // Deliberately DO NOT call hal.display_wait_te()!
        let bar_x = ((self.frame_count * 26) % (DISPLAY_WIDTH as u32)) as i32;
        let buf = &mut self.strips[0];

        let mut y0: u16 = 0;
        while y0 < DISPLAY_HEIGHT {
            let h = (DISPLAY_HEIGHT - y0).min(STRIP_H as u16);
            let w = DISPLAY_WIDTH;
            for local_y in 0..h {
                let row_off = (local_y as usize) * (w as usize) * 2;
                for x in 0..w as i32 {
                    let on_bar = (x - bar_x).abs() < 36;
                    let col = if on_bar {
                        rgb565(0, 255, 160)
                    } else {
                        rgb565(12, 14, 24)
                    };
                    let b = col.to_be_bytes();
                    let p = row_off + (x as usize) * 2;
                    buf[p] = b[0];
                    buf[p + 1] = b[1];
                }
            }
            draw_text_in_strip(
                buf,
                0,
                y0,
                w,
                h,
                88,
                196,
                b"TE OFF: TEARING!",
                3,
                rgb565(255, 80, 110),
            );
            draw_text_in_strip(
                buf,
                0,
                y0,
                w,
                h,
                146,
                402,
                b"NEXT SCENE >",
                2,
                rgb565(255, 255, 255),
            );

            let byte_len = (w as usize) * (h as usize) * 2;
            hal.display_flush_rect(
                0,
                y0,
                w,
                h,
                &buf[..byte_len],
                MemoryRegion::InternalSram,
                false,
            );
            y0 += h;
        }
    }
}

impl Default for StarterOs {
    fn default() -> Self {
        Self::new()
    }
}

impl WaveshareOs for StarterOs {
    fn init(&mut self, hal: &mut dyn BoardHal) {
        hal.display_set_colmod(ColorMode::Rgb565);
        hal.display_set_brightness(235);
        hal.display_set_te_enabled(true);
        hal.report_sram_usage((core::mem::size_of::<Self>() + 24 * 1024) as u32);
        hal.set_debug_label(self.scene.label());
        hal.log_str(
            "[OS] Waveshare 1.75C Starter OS booted! Swipe or press BOOT to switch scenes.",
        );
        self.prev_time_us = hal.time_us();
    }

    fn tick(&mut self, hal: &mut dyn BoardHal) {
        let now = hal.time_us();
        if self.frame_count > 0 && now > self.prev_time_us {
            let dt_us = (now - self.prev_time_us).max(1);
            let inst_fps_x10 = (10_000_000u64 / dt_us).min(999) as u32;
            self.smoothed_fps_x10 = (self.smoothed_fps_x10 * 7 + inst_fps_x10) / 8;
        }
        self.prev_time_us = now;

        self.handle_inputs(hal);

        match self.scene {
            Scene::Watch60Fps => self.render_watch_60fps(hal),
            Scene::StressF64 => self.render_stress_f64(hal),
            Scene::StressPsramThrash => self.render_stress_psram_thrash(hal),
            Scene::StressTearing => self.render_stress_tearing(hal),
        }

        self.frame_count = self.frame_count.wrapping_add(1);
    }
}

/// Fast horizontal RGB565 span fill clipped to the active strip.
#[inline(always)]
fn fill_span_rgb565(
    buf: &mut [u8],
    row_off: usize,
    strip_x: u16,
    strip_w: u16,
    x0: u16,
    x1: u16,
    color: u16,
) {
    let sx0 = x0.max(strip_x);
    let sx1 = x1.min(strip_x + strip_w);
    if sx1 <= sx0 {
        return;
    }
    let be = color.to_be_bytes();
    let mut off = row_off + ((sx0 - strip_x) as usize) * 2;
    let end = row_off + ((sx1 - strip_x) as usize) * 2;
    while off < end {
        buf[off] = be[0];
        buf[off + 1] = be[1];
        off += 2;
    }
}

#[inline(always)]
fn put_px_in_row(buf: &mut [u8], row_off: usize, strip_x: u16, strip_w: u16, x: i32, color: u16) {
    let sx = strip_x as i32;
    if x >= sx && x < sx + strip_w as i32 {
        let be = color.to_be_bytes();
        let off = row_off + ((x - sx) as usize) * 2;
        buf[off] = be[0];
        buf[off + 1] = be[1];
    }
}

/// Bounding-box clipped 3D IMU spirit-level bubble (~2,000 pixels touched instead of 190,000!).
#[allow(clippy::too_many_arguments)]
fn draw_filled_bubble_in_strip(
    buf: &mut [u8],
    strip_x: u16,
    strip_y: u16,
    strip_w: u16,
    strip_h: u16,
    cx: i32,
    cy: i32,
    bubble_col: u16,
    core_col: u16,
    rim_col: u16,
) {
    let r = 23i32;
    let y_start = (cy - r).max(strip_y as i32);
    let y_end = (cy + r).min((strip_y + strip_h) as i32 - 1);
    if y_start > y_end {
        return;
    }
    let x_start = (cx - r).max(strip_x as i32);
    let x_end = (cx + r).min((strip_x + strip_w) as i32 - 1);
    if x_start > x_end {
        return;
    }
    for y in y_start..=y_end {
        let dy = y - cy;
        let dy2 = dy * dy;
        let row_off = ((y - strip_y as i32) as usize) * (strip_w as usize) * 2;
        for x in x_start..=x_end {
            let dx = x - cx;
            let d2 = dx * dx + dy2;
            if d2 < 23 * 23 {
                let off = row_off + ((x - strip_x as i32) as usize) * 2;
                let bg = u16::from_be_bytes([buf[off], buf[off + 1]]);
                let col = if d2 < 7 * 7 {
                    core_col
                } else if d2 < 19 * 19 {
                    blend_rgb565_5bit(bg, bubble_col, 20)
                } else {
                    blend_rgb565_5bit(bg, rim_col, 10)
                };
                let be = col.to_be_bytes();
                buf[off] = be[0];
                buf[off + 1] = be[1];
            }
        }
    }
}

/// Bounding-box clipped touch ripple ring.
#[allow(clippy::too_many_arguments)]
fn draw_ring_in_strip(
    buf: &mut [u8],
    strip_x: u16,
    strip_y: u16,
    strip_w: u16,
    strip_h: u16,
    cx: i32,
    cy: i32,
    radius: i32,
    color: u16,
) {
    let outer = radius + 2;
    let inner = (radius - 3).max(0);
    let y_start = (cy - outer).max(strip_y as i32);
    let y_end = (cy + outer).min((strip_y + strip_h) as i32 - 1);
    if y_start > y_end {
        return;
    }
    let x_start = (cx - outer).max(strip_x as i32);
    let x_end = (cx + outer).min((strip_x + strip_w) as i32 - 1);
    if x_start > x_end {
        return;
    }
    let r_in2 = inner * inner;
    let r_out2 = outer * outer;
    for y in y_start..=y_end {
        let dy = y - cy;
        let dy2 = dy * dy;
        let row_off = ((y - strip_y as i32) as usize) * (strip_w as usize) * 2;
        for x in x_start..=x_end {
            let dx = x - cx;
            let d2 = dx * dx + dy2;
            if d2 >= r_in2 && d2 <= r_out2 {
                let off = row_off + ((x - strip_x as i32) as usize) * 2;
                let bg = u16::from_be_bytes([buf[off], buf[off + 1]]);
                let col = blend_rgb565_5bit(bg, color, 22).to_be_bytes();
                buf[off] = col[0];
                buf[off + 1] = col[1];
            }
        }
    }
}

/// Draw crisp bitmap text clipped cleanly to the active strip `(strip_x, strip_y, strip_w, strip_h)`.
#[allow(clippy::too_many_arguments)]
fn draw_text_in_strip(
    buf: &mut [u8],
    strip_x: u16,
    strip_y: u16,
    strip_w: u16,
    strip_h: u16,
    x: i32,
    y: i32,
    text: &[u8],
    scale: i32,
    color: u16,
) {
    let sy0 = strip_y as i32;
    let sy1 = sy0 + strip_h as i32;
    if y + 7 * scale <= sy0 || y >= sy1 {
        return;
    }
    let sx0 = strip_x as i32;
    let sx1 = sx0 + strip_w as i32;
    let be = color.to_be_bytes();

    for (ci, &ch) in text.iter().enumerate() {
        let gx = x + (ci as i32) * 6 * scale;
        if gx + 5 * scale <= sx0 || gx >= sx1 {
            continue;
        }
        let rows = glyph_5x7(ch);
        for (ry, &mask) in rows.iter().enumerate() {
            if mask == 0 {
                continue;
            }
            for sdy in 0..scale {
                let py = y + (ry as i32) * scale + sdy;
                if py < sy0 || py >= sy1 {
                    continue;
                }
                let local_y = (py - sy0) as usize;
                let row_base = local_y * (strip_w as usize) * 2;
                for rx in 0..5 {
                    if (mask & (1 << (4 - rx))) != 0 {
                        for sdx in 0..scale {
                            let px = gx + rx * scale + sdx;
                            if px >= sx0 && px < sx1 {
                                let off = row_base + ((px - sx0) as usize) * 2;
                                buf[off] = be[0];
                                buf[off + 1] = be[1];
                            }
                        }
                    }
                }
            }
        }
    }
}

// ── WebAssembly Guest Entrypoints (for deterministic Xtensa LX7 cycle-metered VM) ──

#[cfg(target_arch = "wasm32")]
mod wasm_entry {
    use super::*;
    use waveshare_175c_hal::wasm_hal::WasmBoardHal;

    static mut OS_STATE: StarterOs = StarterOs::new();

    #[panic_handler]
    fn panic(_info: &core::panic::PanicInfo) -> ! {
        core::arch::wasm32::unreachable()
    }

    #[no_mangle]
    pub extern "C" fn os_init() {
        let mut hal = WasmBoardHal;
        unsafe {
            let ptr = core::ptr::addr_of_mut!(OS_STATE);
            (*ptr).init(&mut hal);
        }
    }

    #[no_mangle]
    pub extern "C" fn os_frame() {
        let mut hal = WasmBoardHal;
        unsafe {
            let ptr = core::ptr::addr_of_mut!(OS_STATE);
            (*ptr).tick(&mut hal);
        }
    }
}
