//! Chipone CO5300 466×466 Circular AMOLED Display + 4-bit QSPI GDMA + 60 Hz TE Scanline Physics.
//!
//! Accurately simulates:
//! - 40 MHz vs 80 MHz QSPI effective bandwidth (~18.6 MB/s vs ~37.2 MB/s)
//! - 12 µs per-transaction QSPI CS/command overhead
//! - Asynchronous GDMA transfer progression overlapped with CPU execution
//! - Continuous 60 Hz panel scanline sweep (15.40 ms active + 1.27 ms VBlank / TE pulse)
//! - Authentic horizontal screen tearing when GRAM writes cross the active scanline!
//! - CO5300 2-pixel even alignment requirement for CASET/RASET

use waveshare_175c_hal::color::rgb565_to_rgb888;
use waveshare_175c_hal::hw::{
    ACTIVE_SCAN_US, CO5300_ALIGNMENT, DISPLAY_HEIGHT, DISPLAY_PIXELS, DISPLAY_RADIUS,
    DISPLAY_WIDTH, FRAME_PERIOD_US,
};
use waveshare_175c_hal::types::{ColorMode, MemoryRegion};

/// Fixed SPI2 QSPI command + CS + GDMA descriptor setup overhead in microseconds.
pub const QSPI_TXN_OVERHEAD_US: f64 = 12.0;
/// QSPI protocol efficiency factor (accounts for 0x32 opcode, 24-bit addr, DMA gaps).
pub const QSPI_EFFICIENCY: f64 = 0.93;

/// An in-flight asynchronous QSPI GDMA transfer to CO5300 GRAM.
#[derive(Clone)]
pub struct PendingDmaTransfer {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub color_mode: ColorMode,
    pub src_region: MemoryRegion,
    pub data: Vec<u8>,
    pub start_us: f64,
    pub end_us: f64,
    pub rows_committed: u16,
    pub saw_ahead_of_scan: bool,
    pub saw_behind_scan: bool,
    pub tear_recorded: bool,
}

pub struct Co5300Display {
    /// Internal CO5300 GRAM (466×466 RGB565).
    pub gram: Vec<u16>,
    /// Physically scanned-out RGBA8888 framebuffer (what the user sees on the AMOLED glass).
    pub presented_rgba: Vec<u8>,
    /// Current color mode (RGB565 or RGB888).
    pub color_mode: ColorMode,
    /// AMOLED brightness register (0..=255, CO5300 0x51 WRDISBV).
    pub brightness: u8,
    /// TE (Tearing Effect) pin enabled on GPIO 13.
    pub te_enabled: bool,
    /// Configured QSPI clock frequency in MHz (typically 80 MHz or 40 MHz).
    pub qspi_clock_mhz: u32,
    /// Last virtual timestamp processed by the panel scanline engine.
    pub last_scan_us: f64,
    /// Current scanline row (`0..466` active, `466` = VBlank).
    pub current_scanline: u16,
    /// In-flight QSPI GDMA transfer (SPI2 supports one active DMA stream at a time).
    pub active_dma: Option<PendingDmaTransfer>,

    // Per-frame telemetry
    pub frame_qspi_bytes: u64,
    pub frame_qspi_txns: u32,
    pub frame_qspi_dma_us: f64,
    pub frame_dma_stall_us: f64,
    pub frame_te_wait_us: f64,
    pub frame_tearing_events: u32,
    pub last_tear_row: Option<u16>,
    pub alignment_violations: u64,
    pub avg_luminance: f32,
}

impl Co5300Display {
    pub fn new(qspi_clock_mhz: u32) -> Self {
        let mut presented_rgba = vec![0u8; DISPLAY_PIXELS * 4];
        for px in presented_rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        Self {
            gram: vec![0u16; DISPLAY_PIXELS],
            presented_rgba,
            color_mode: ColorMode::Rgb565,
            brightness: 235,
            te_enabled: true,
            qspi_clock_mhz,
            last_scan_us: 0.0,
            current_scanline: 0,
            active_dma: None,
            frame_qspi_bytes: 0,
            frame_qspi_txns: 0,
            frame_qspi_dma_us: 0.0,
            frame_dma_stall_us: 0.0,
            frame_te_wait_us: 0.0,
            frame_tearing_events: 0,
            last_tear_row: None,
            alignment_violations: 0,
            avg_luminance: 0.0,
        }
    }

    pub fn reset_frame_stats(&mut self) {
        self.frame_qspi_bytes = 0;
        self.frame_qspi_txns = 0;
        self.frame_qspi_dma_us = 0.0;
        self.frame_dma_stall_us = 0.0;
        self.frame_te_wait_us = 0.0;
        self.frame_tearing_events = 0;
    }

    /// Effective QSPI throughput in bytes per microsecond (MB/s).
    #[inline]
    pub fn qspi_bytes_per_us(&self) -> f64 {
        // 4 data lanes -> 0.5 bytes per clock cycle * efficiency
        (self.qspi_clock_mhz as f64) * 0.5 * QSPI_EFFICIENCY
    }

    /// Calculate realistic QSPI DMA transfer duration in microseconds for `byte_count` bytes.
    #[inline]
    pub fn transfer_duration_us(&self, byte_count: usize) -> f64 {
        QSPI_TXN_OVERHEAD_US + (byte_count as f64) / self.qspi_bytes_per_us()
    }

    /// Returns true if an active QSPI DMA transfer is currently pulling bytes from Octal PSRAM.
    #[inline]
    pub fn is_dma_reading_psram(&self, now_us: f64) -> bool {
        if let Some(dma) = &self.active_dma {
            dma.src_region == MemoryRegion::Psram && now_us < dma.end_us
        } else {
            false
        }
    }

    #[inline]
    pub fn is_dma_busy(&self, now_us: f64) -> bool {
        self.active_dma.as_ref().is_some_and(|d| now_us < d.end_us)
    }

    /// Compute scanline row (`0..466` active, `466` = VBlank) at virtual timestamp `t_us`.
    #[inline]
    pub fn scanline_at(t_us: f64) -> u16 {
        let phase = t_us.rem_euclid(FRAME_PERIOD_US);
        if phase < ACTIVE_SCAN_US {
            let row = ((phase / ACTIVE_SCAN_US) * (DISPLAY_HEIGHT as f64)) as u16;
            row.min(DISPLAY_HEIGHT - 1)
        } else {
            DISPLAY_HEIGHT // VBlank
        }
    }

    /// Next VBlank / TE rising edge timestamp strictly after `now_us`.
    pub fn next_te_edge_us(now_us: f64) -> f64 {
        let frame_idx = (now_us / FRAME_PERIOD_US).floor();
        let te_start = frame_idx * FRAME_PERIOD_US + ACTIVE_SCAN_US;
        if now_us < te_start {
            te_start
        } else {
            (frame_idx + 1.0) * FRAME_PERIOD_US + ACTIVE_SCAN_US
        }
    }

    /// Advance the physical panel scanline and progressive GDMA GRAM writes up to `now_us`.
    ///
    /// Uses exact discrete row-event ordering (DMA row commit timestamps vs panel scanline
    /// latch timestamps) so the scanned framebuffer and tear count are strictly invariant to
    /// how often the caller invokes `advance_to`.
    pub fn advance_to(&mut self, now_us: f64) {
        if now_us <= self.last_scan_us {
            self.current_scanline = Self::scanline_at(now_us);
            return;
        }

        let row_scan_us = ACTIVE_SCAN_US / (DISPLAY_HEIGHT as f64);
        let mut t = self.last_scan_us;

        // While a GDMA transfer is active, interleave individual DMA row commits and panel
        // scanline row latches in exact chronological timestamp order.
        while t < now_us {
            let Some(next_dma_t) = self.next_dma_row_commit_us() else {
                // No active DMA left: fast-path scan the remaining interval directly.
                self.scan_rows_between(t, now_us);
                break;
            };

            let next_scan_t = Self::next_scan_row_latch_us(t, row_scan_us);
            let event_t = next_dma_t.min(next_scan_t).min(now_us);

            // Process whichever physical event happens first at `event_t`.
            if next_dma_t <= next_scan_t && next_dma_t <= now_us {
                self.commit_one_dma_row(next_dma_t);
            }
            if next_scan_t <= now_us && (next_scan_t - event_t).abs() <= 1e-6 {
                let row = Self::scanline_at((next_scan_t - row_scan_us * 0.5).max(0.0));
                if row < DISPLAY_HEIGHT {
                    self.latch_row_to_glass(row);
                    if row == DISPLAY_HEIGHT - 1 {
                        self.recompute_luminance_sample();
                    }
                }
            }

            // Advance `t` strictly forward to avoid floating-point stalls.
            t = if event_t > t {
                event_t
            } else {
                (t + 1e-4).min(now_us)
            };

            // Retire completed DMA once `t` reaches `end_us`.
            if let Some(dma) = &self.active_dma {
                if t >= dma.end_us && dma.rows_committed >= dma.h {
                    self.active_dma = None;
                }
            }
        }

        self.last_scan_us = now_us;
        self.current_scanline = Self::scanline_at(now_us);
    }

    /// Exact virtual timestamp when the next uncommitted DMA row finishes writing to GRAM.
    fn next_dma_row_commit_us(&self) -> Option<f64> {
        let dma = self.active_dma.as_ref()?;
        if dma.h == 0 || dma.rows_committed >= dma.h {
            return Some(dma.end_us);
        }
        let dur = (dma.end_us - dma.start_us).max(0.0);
        let frac = ((dma.rows_committed + 1) as f64) / (dma.h as f64);
        Some(dma.start_us + dur * frac)
    }

    /// Exact virtual timestamp strictly after `t_us` when the next active scanline row latches.
    fn next_scan_row_latch_us(t_us: f64, row_scan_us: f64) -> f64 {
        let frame_idx = (t_us / FRAME_PERIOD_US).floor();
        let frame_start = frame_idx * FRAME_PERIOD_US;
        let phase = t_us - frame_start;
        if phase < ACTIVE_SCAN_US {
            let next_row_idx = (phase / row_scan_us).floor() + 1.0;
            let cand = frame_start + next_row_idx * row_scan_us;
            if cand > t_us + 1e-6 {
                cand
            } else {
                frame_start + (next_row_idx + 1.0) * row_scan_us
            }
        } else {
            // In VBlank: first row of next frame latches at `next_frame_start + row_scan_us`.
            (frame_idx + 1.0) * FRAME_PERIOD_US + row_scan_us
        }
    }

    fn commit_one_dma_row(&mut self, at_us: f64) {
        let Some(mut dma) = self.active_dma.take() else {
            return;
        };

        if dma.rows_committed < dma.h {
            let local_y = dma.rows_committed;
            let dst_y = dma.y.saturating_add(local_y);
            let scanline_now = Self::scanline_at(at_us);

            if dst_y < DISPLAY_HEIGHT {
                // Tearing detection: detect the exact row where GRAM writes cross the active
                // scanline in either direction (DMA overtaking scanline OR scanline overtaking DMA).
                if scanline_now < DISPLAY_HEIGHT {
                    let crossed = if dst_y == scanline_now {
                        true
                    } else if dst_y > scanline_now {
                        dma.saw_ahead_of_scan = true;
                        dma.saw_behind_scan
                    } else {
                        dma.saw_behind_scan = true;
                        dma.saw_ahead_of_scan
                    };
                    if crossed && !dma.tear_recorded {
                        self.frame_tearing_events += 1;
                        self.last_tear_row = Some(dst_y);
                        dma.tear_recorded = true;
                    }
                }

                let bpp = dma.color_mode.bytes_per_pixel();
                let row_bytes = (dma.w as usize) * bpp;
                let src_row_start = (local_y as usize) * row_bytes;
                let dst_row_base = (dst_y as usize) * (DISPLAY_WIDTH as usize);
                for local_x in 0..dma.w {
                    let dst_x = dma.x.saturating_add(local_x);
                    if dst_x >= DISPLAY_WIDTH {
                        break;
                    }
                    let src_idx = src_row_start + (local_x as usize) * bpp;
                    let pixel = match dma.color_mode {
                        ColorMode::Rgb565 => {
                            if src_idx + 1 < dma.data.len() {
                                u16::from_be_bytes([dma.data[src_idx], dma.data[src_idx + 1]])
                            } else {
                                0
                            }
                        }
                        ColorMode::Rgb888 => {
                            if src_idx + 2 < dma.data.len() {
                                waveshare_175c_hal::color::rgb565(
                                    dma.data[src_idx],
                                    dma.data[src_idx + 1],
                                    dma.data[src_idx + 2],
                                )
                            } else {
                                0
                            }
                        }
                    };
                    self.gram[dst_row_base + (dst_x as usize)] = pixel;
                }
            }
            dma.rows_committed += 1;
        }

        if at_us < dma.end_us || dma.rows_committed < dma.h {
            self.active_dma = Some(dma);
        }
    }

    fn scan_rows_between(&mut self, t0: f64, t1: f64) {
        if t1 <= t0 {
            return;
        }
        // If >= 1 full frame elapsed, refresh entire panel from current GRAM
        if (t1 - t0) >= FRAME_PERIOD_US {
            for y in 0..DISPLAY_HEIGHT {
                self.latch_row_to_glass(y);
            }
            self.recompute_luminance_sample();
            return;
        }

        let r0 = Self::scanline_at(t0);
        let r1 = Self::scanline_at(t1);
        if r0 == r1 {
            return;
        }
        if r0 < r1 {
            let end = r1.min(DISPLAY_HEIGHT);
            for y in r0..end {
                self.latch_row_to_glass(y);
            }
            if r1 >= DISPLAY_HEIGHT {
                self.recompute_luminance_sample();
            }
        } else {
            // Wrapped across VBlank into next frame
            for y in r0..DISPLAY_HEIGHT {
                self.latch_row_to_glass(y);
            }
            self.recompute_luminance_sample();
            let end = r1.min(DISPLAY_HEIGHT);
            for y in 0..end {
                self.latch_row_to_glass(y);
            }
        }
    }

    #[inline]
    fn latch_row_to_glass(&mut self, y: u16) {
        let row_base = (y as usize) * (DISPLAY_WIDTH as usize);
        let br = self.brightness as u32;
        for x in 0..DISPLAY_WIDTH as usize {
            let c = self.gram[row_base + x];
            let (r, g, b) = rgb565_to_rgb888(c);
            let dst = (row_base + x) * 4;
            // Apply AMOLED hardware brightness scaling (WRDISBV)
            self.presented_rgba[dst] = ((r as u32 * br) / 255) as u8;
            self.presented_rgba[dst + 1] = ((g as u32 * br) / 255) as u8;
            self.presented_rgba[dst + 2] = ((b as u32 * br) / 255) as u8;
            self.presented_rgba[dst + 3] = 255;
        }
    }

    fn recompute_luminance_sample(&mut self) {
        // Sample every 16th pixel for fast, accurate AMOLED power draw estimation
        let mut sum = 0u64;
        let mut count = 0u64;
        let stride = 16;
        for i in (0..DISPLAY_PIXELS).step_by(stride) {
            let idx = i * 4;
            let lum = (self.presented_rgba[idx] as u64 * 77
                + self.presented_rgba[idx + 1] as u64 * 150
                + self.presented_rgba[idx + 2] as u64 * 29)
                >> 8;
            sum += lum;
            count += 1;
        }
        self.avg_luminance = if count > 0 {
            (sum as f32) / (count as f32 * 255.0)
        } else {
            0.0
        };
    }

    /// Submit a QSPI pixel flush. Returns `(stall_us, dma_duration_us)` so the SoC advances CPU virtual time
    /// if the previous DMA was still busy or if `async_dma == false`.
    #[allow(clippy::too_many_arguments)]
    pub fn submit_flush(
        &mut self,
        now_us: f64,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        pixels: &[u8],
        src_region: MemoryRegion,
        async_dma: bool,
    ) -> (f64, f64) {
        self.advance_to(now_us);

        // Enforce CO5300 2-pixel alignment hardware check
        if !x.is_multiple_of(CO5300_ALIGNMENT)
            || !y.is_multiple_of(CO5300_ALIGNMENT)
            || !w.is_multiple_of(CO5300_ALIGNMENT)
            || !h.is_multiple_of(CO5300_ALIGNMENT)
        {
            self.alignment_violations += 1;
        }

        // If SPI2 GDMA is already busy with a previous transfer, CPU must wait for it to finish
        let mut stall_us = 0.0;
        let start_us = if let Some(prev) = &self.active_dma {
            if prev.end_us > now_us {
                stall_us = prev.end_us - now_us;
                let done_t = prev.end_us;
                self.advance_to(done_t);
                done_t
            } else {
                now_us
            }
        } else {
            now_us
        };

        let expected_bytes = (w as usize) * (h as usize) * self.color_mode.bytes_per_pixel();
        let byte_count = pixels.len().min(expected_bytes);
        let duration_us = self.transfer_duration_us(byte_count);
        let end_us = start_us + duration_us;

        self.frame_qspi_bytes += byte_count as u64;
        self.frame_qspi_txns += 1;
        self.frame_qspi_dma_us += duration_us;
        self.frame_dma_stall_us += stall_us;

        self.active_dma = Some(PendingDmaTransfer {
            x,
            y,
            w,
            h,
            color_mode: self.color_mode,
            src_region,
            data: pixels[..byte_count].to_vec(),
            start_us,
            end_us,
            rows_committed: 0,
            saw_ahead_of_scan: false,
            saw_behind_scan: false,
            tear_recorded: false,
        });

        if !async_dma {
            self.advance_to(end_us);
            self.frame_dma_stall_us += duration_us;
            stall_us += duration_us;
        }

        (stall_us, duration_us)
    }

    /// Wait until the current in-flight QSPI DMA transfer completes. Returns stall time in µs.
    pub fn wait_dma_done(&mut self, now_us: f64) -> f64 {
        self.advance_to(now_us);
        if let Some(dma) = &self.active_dma {
            if dma.end_us > now_us {
                let stall = dma.end_us - now_us;
                let end_t = dma.end_us;
                self.advance_to(end_t);
                self.frame_dma_stall_us += stall;
                return stall;
            }
        }
        0.0
    }

    /// Export a 466×466 PNG screenshot. If `circular_mask` is true, renders the physical
    /// circular 1.75" AMOLED glass aperture (pixels outside radius 233 are transparent/black bezel).
    pub fn save_png(&self, path: &std::path::Path, circular_mask: bool) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
        let w = std::io::BufWriter::new(file);
        let mut encoder = png::Encoder::new(w, DISPLAY_WIDTH as u32, DISPLAY_HEIGHT as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;

        if !circular_mask {
            writer
                .write_image_data(&self.presented_rgba)
                .map_err(|e| e.to_string())?;
        } else {
            let mut masked = self.presented_rgba.clone();
            let r = DISPLAY_RADIUS as f32;
            let r_sq = r * r;
            for y in 0..DISPLAY_HEIGHT {
                for x in 0..DISPLAY_WIDTH {
                    let dx = x as f32 + 0.5 - r;
                    let dy = y as f32 + 0.5 - r;
                    if dx * dx + dy * dy > r_sq {
                        let idx = ((y as usize) * (DISPLAY_WIDTH as usize) + (x as usize)) * 4;
                        masked[idx] = 0;
                        masked[idx + 1] = 0;
                        masked[idx + 2] = 0;
                        masked[idx + 3] = 0;
                    }
                }
            }
            writer
                .write_image_data(&masked)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
