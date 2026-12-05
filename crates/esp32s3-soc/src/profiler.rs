//! Per-frame metrics, rolling history, and AI-agent-friendly JSON performance report
//! with automatic ESP32-S3 60 FPS bottleneck diagnosis.

use serde::{Deserialize, Serialize};
use waveshare_175c_hal::hw::{
    CYCLES_PER_60HZ_FRAME, FRAME_PERIOD_US, INTERNAL_SRAM_BYTES, PSRAM_BYTES,
};

/// Detailed Xtensa LX7 cycle breakdown reported by the deterministic WASM cycle-meter
/// (or estimated in native mode).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct CycleBreakdown {
    pub alu_cycles: u64,
    pub muldiv_cycles: u64,
    pub fpu_f32_cycles: u64,
    pub f64_softfloat_cycles: u64,
    pub branch_cycles: u64,
    pub sram_mem_cycles: u64,
    pub psram_stall_cycles: u64,
    pub radio_isr_cycles: u64,
}

impl CycleBreakdown {
    #[inline]
    pub fn total(&self) -> u64 {
        self.alu_cycles
            + self.muldiv_cycles
            + self.fpu_f32_cycles
            + self.f64_softfloat_cycles
            + self.branch_cycles
            + self.sram_mem_cycles
            + self.psram_stall_cycles
            + self.radio_isr_cycles
    }
}

/// Complete telemetry snapshot for a single simulated OS frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameMetrics {
    pub frame_index: u64,
    pub virtual_time_ms: f64,
    pub frame_time_ms: f64,
    pub instant_fps: f64,
    pub cpu_time_ms: f64,
    pub qspi_dma_ms: f64,
    pub dma_stall_ms: f64,
    pub te_wait_ms: f64,
    pub i2c_ms: f64,
    pub cycles: CycleBreakdown,
    pub total_cycles: u64,
    pub qspi_bytes: u64,
    pub qspi_txns: u32,
    pub psram_hits: u64,
    pub psram_misses: u64,
    pub psram_contention_misses: u64,
    pub tearing_events: u32,
    pub sram_used_bytes: u32,
    pub psram_used_bytes: u32,
    pub power_mw: u16,
    pub debug_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerfSummary {
    pub frames_simulated: u64,
    pub total_virtual_time_ms: f64,
    pub avg_fps: f64,
    pub min_fps: f64,
    pub avg_frame_ms: f64,
    pub p95_frame_ms: f64,
    pub p99_frame_ms: f64,
    pub max_frame_ms: f64,
    pub dropped_frames_60hz: u64,
    pub total_tearing_events: u64,
    pub budget_60fps_pass: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryReport {
    pub sram_total_bytes: usize,
    pub sram_peak_bytes: u32,
    pub sram_oom_faults: u64,
    pub psram_total_bytes: usize,
    pub psram_peak_bytes: u32,
    pub co5300_alignment_violations: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BusReport {
    pub qspi_clock_mhz: u32,
    pub avg_qspi_bytes_per_frame: f64,
    pub avg_qspi_dma_ms: f64,
    pub avg_dma_stall_ms: f64,
    pub avg_te_wait_ms: f64,
    pub avg_i2c_ms: f64,
    pub psram_cache_hit_rate: f64,
    pub total_psram_misses: u64,
    pub total_psram_contention_misses: u64,
}

/// Complete machine-readable JSON report emitted for AI coding agents & CI benchmarks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerfReport {
    pub board: String,
    pub execution_mode: String,
    pub wifi_enabled: bool,
    pub ble_enabled: bool,
    pub summary: PerfSummary,
    pub avg_cycles_per_frame: CycleBreakdown,
    pub bus: BusReport,
    pub memory: MemoryReport,
    pub bottlenecks: Vec<String>,
    pub frames: Vec<FrameMetrics>,
}

impl PerfReport {
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        execution_mode: String,
        qspi_clock_mhz: u32,
        wifi_enabled: bool,
        ble_enabled: bool,
        sram_peak_bytes: u32,
        sram_oom_faults: u64,
        psram_peak_bytes: u32,
        co5300_alignment_violations: u64,
        frames: Vec<FrameMetrics>,
    ) -> Self {
        let n = frames.len().max(1) as f64;
        let mut sorted_ms: Vec<f64> = frames.iter().map(|f| f.frame_time_ms).collect();
        sorted_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

        let total_ms: f64 = sorted_ms.iter().sum();
        let avg_frame_ms = total_ms / n;
        let avg_fps = if avg_frame_ms > 0.0 {
            1000.0 / avg_frame_ms
        } else {
            0.0
        };
        let max_frame_ms = sorted_ms.last().copied().unwrap_or(0.0);
        let min_fps = if max_frame_ms > 0.0 {
            1000.0 / max_frame_ms
        } else {
            0.0
        };
        let p95_idx = (((sorted_ms.len() as f64) * 0.95).ceil() as usize)
            .saturating_sub(1)
            .min(sorted_ms.len().saturating_sub(1));
        let p99_idx = (((sorted_ms.len() as f64) * 0.99).ceil() as usize)
            .saturating_sub(1)
            .min(sorted_ms.len().saturating_sub(1));
        let p95_frame_ms = sorted_ms.get(p95_idx).copied().unwrap_or(0.0);
        let p99_frame_ms = sorted_ms.get(p99_idx).copied().unwrap_or(0.0);

        let budget_ms = FRAME_PERIOD_US / 1000.0; // 16.6667 ms
        let dropped_frames_60hz = frames
            .iter()
            .filter(|f| f.frame_time_ms > budget_ms + 0.35)
            .count() as u64;
        let total_tearing_events: u64 = frames.iter().map(|f| f.tearing_events as u64).sum();

        let sum_cycles = |f: fn(&CycleBreakdown) -> u64| -> u64 {
            (frames.iter().map(|m| f(&m.cycles)).sum::<u64>() as f64 / n).round() as u64
        };
        let avg_cycles = CycleBreakdown {
            alu_cycles: sum_cycles(|c| c.alu_cycles),
            muldiv_cycles: sum_cycles(|c| c.muldiv_cycles),
            fpu_f32_cycles: sum_cycles(|c| c.fpu_f32_cycles),
            f64_softfloat_cycles: sum_cycles(|c| c.f64_softfloat_cycles),
            branch_cycles: sum_cycles(|c| c.branch_cycles),
            sram_mem_cycles: sum_cycles(|c| c.sram_mem_cycles),
            psram_stall_cycles: sum_cycles(|c| c.psram_stall_cycles),
            radio_isr_cycles: sum_cycles(|c| c.radio_isr_cycles),
        };

        let avg_qspi_bytes = frames.iter().map(|f| f.qspi_bytes as f64).sum::<f64>() / n;
        let avg_qspi_dma_ms = frames.iter().map(|f| f.qspi_dma_ms).sum::<f64>() / n;
        let avg_dma_stall_ms = frames.iter().map(|f| f.dma_stall_ms).sum::<f64>() / n;
        let avg_te_wait_ms = frames.iter().map(|f| f.te_wait_ms).sum::<f64>() / n;
        let avg_i2c_ms = frames.iter().map(|f| f.i2c_ms).sum::<f64>() / n;

        let total_hits: u64 = frames.iter().map(|f| f.psram_hits).sum();
        let total_misses: u64 = frames.iter().map(|f| f.psram_misses).sum();
        let total_contention: u64 = frames.iter().map(|f| f.psram_contention_misses).sum();
        let psram_cache_hit_rate = if total_hits + total_misses > 0 {
            (total_hits as f64) / ((total_hits + total_misses) as f64)
        } else {
            1.0
        };

        // Automatic hardware bottleneck diagnosis for AI agents!
        let mut bottlenecks = Vec::new();
        if avg_cycles.f64_softfloat_cycles > 250_000 {
            let pct =
                (avg_cycles.f64_softfloat_cycles as f64 / CYCLES_PER_60HZ_FRAME as f64) * 100.0;
            bottlenecks.push(format!(
                "SOFT-FLOAT f64 TRAP: {} cycles/frame ({:.1}% of 60Hz budget). ESP32-S3 has NO f64 FPU — replace f64 with f32 or fixed-point integer math!",
                avg_cycles.f64_softfloat_cycles, pct
            ));
        }
        if total_misses > 0 && psram_cache_hit_rate < 0.80 {
            bottlenecks.push(format!(
                "PSRAM 32KB DCACHE THRASHING: hit rate is {:.1}% ({} misses, {} avg stall cycles/frame). Access PSRAM sequentially (row-major) or stage strips in Internal SRAM!",
                psram_cache_hit_rate * 100.0,
                total_misses,
                avg_cycles.psram_stall_cycles
            ));
        }
        if total_contention > 500 {
            bottlenecks.push(format!(
                "MSPI PSRAM/DMA BUS CONTENTION: {} PSRAM misses overlapped with PSRAM QSPI DMA. Use double-buffered Internal SRAM strip buffers for display_flush_rect!",
                total_contention
            ));
        }
        if avg_qspi_dma_ms > 15.0 {
            bottlenecks.push(format!(
                "QSPI BANDWIDTH LIMIT: average DMA transfer is {:.2} ms/frame at {} MHz ({:.0} KB/frame). Use 80 MHz QSPI, RGB565, circular clipping, or dirty-rect updates!",
                avg_qspi_dma_ms,
                qspi_clock_mhz,
                avg_qspi_bytes / 1024.0
            ));
        }
        if avg_dma_stall_ms > 4.0 && avg_frame_ms > budget_ms + 0.5 {
            bottlenecks.push(format!(
                "BLOCKING QSPI DMA STALL: CPU stalled {:.2} ms/frame waiting on QSPI. Use async_dma=true with ping-pong Internal SRAM strip buffers to overlap CPU + DMA!",
                avg_dma_stall_ms
            ));
        }
        if avg_cycles.muldiv_cycles > 600_000 {
            bottlenecks.push(format!(
                "HEAVY INTEGER DIVISION/MUL: {} cycles/frame in mul/div (Xtensa LX7 32-bit div takes ~32 cycles). Replace inner-loop divisions with shifts or reciprocal multiplies!",
                avg_cycles.muldiv_cycles
            ));
        }
        if total_tearing_events > 0 {
            bottlenecks.push(format!(
                "AMOLED SCREEN TEARING: {} tearing events detected. Enable TE (display_set_te_enabled(true)) and call display_wait_te() before flushing within 16.67 ms!",
                total_tearing_events
            ));
        }
        if co5300_alignment_violations > 0 {
            bottlenecks.push(format!(
                "CO5300 ALIGNMENT VIOLATIONS: {} flush rects had odd x/y/w/h coordinates. CO5300 requires even (multiple of 2) CASET/RASET bounds!",
                co5300_alignment_violations
            ));
        }
        if sram_oom_faults > 0 {
            bottlenecks.push(format!(
                "INTERNAL SRAM EXHAUSTED (512 KB limit): {} OOM faults (peak {} KB). Move large framebuffers/assets to Octal PSRAM or disable Wi-Fi/BLE!",
                sram_oom_faults,
                sram_peak_bytes / 1024
            ));
        }
        if avg_i2c_ms > 1.5 {
            bottlenecks.push(format!(
                "EXCESSIVE I2C POLLING: {:.2} ms/frame spent on 400 kHz I2C bus. Poll PMIC/RTC at 1-2 Hz and touch/IMU only once per frame!",
                avg_i2c_ms
            ));
        }

        let budget_60fps_pass =
            avg_fps >= 58.0 && total_tearing_events == 0 && sram_oom_faults == 0;

        Self {
            board: "Waveshare ESP32-S3-Touch-AMOLED-1.75C (ESP32-S3R8 + CO5300 + CST9217)"
                .to_string(),
            execution_mode,
            wifi_enabled,
            ble_enabled,
            summary: PerfSummary {
                frames_simulated: frames.len() as u64,
                total_virtual_time_ms: total_ms,
                avg_fps,
                min_fps,
                avg_frame_ms,
                p95_frame_ms,
                p99_frame_ms,
                max_frame_ms,
                dropped_frames_60hz,
                total_tearing_events,
                budget_60fps_pass,
            },
            avg_cycles_per_frame: avg_cycles,
            bus: BusReport {
                qspi_clock_mhz,
                avg_qspi_bytes_per_frame: avg_qspi_bytes,
                avg_qspi_dma_ms,
                avg_dma_stall_ms,
                avg_te_wait_ms,
                avg_i2c_ms,
                psram_cache_hit_rate,
                total_psram_misses: total_misses,
                total_psram_contention_misses: total_contention,
            },
            memory: MemoryReport {
                sram_total_bytes: INTERNAL_SRAM_BYTES,
                sram_peak_bytes,
                sram_oom_faults,
                psram_total_bytes: PSRAM_BYTES,
                psram_peak_bytes,
                co5300_alignment_violations,
            },
            bottlenecks,
            frames,
        }
    }
}
