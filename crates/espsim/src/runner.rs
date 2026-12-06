//! Unified emulator runner supporting BOTH:
//! 1. Deterministic Xtensa LX7 cycle-metered WASM VM (`WasmGuestRunner`)
//! 2. Native Rust OS fallback (`StarterOs` with calibrated slowdown + full QSPI/PSRAM/TE physics)

use std::path::{Path, PathBuf};
use std::time::Instant;

use esp32s3_soc::profiler::{CycleBreakdown, FrameMetrics};
use esp32s3_soc::{SocConfig, VirtualBoard};
use esp32s3_wasm_vm::WasmGuestRunner;
use os_starter::StarterOs;
use waveshare_175c_hal::WaveshareOs;

pub enum EmulatorRunner {
    Wasm {
        path: PathBuf,
        runner: Box<WasmGuestRunner>,
    },
    Native {
        board: Box<VirtualBoard>,
        os: Box<StarterOs>,
        initialized: bool,
    },
}

impl EmulatorRunner {
    pub fn new_wasm(path: &Path, config: SocConfig) -> Result<Self, String> {
        let board = VirtualBoard::new(config);
        let mut runner = WasmGuestRunner::from_file(path, board)?;
        runner.init()?;
        Ok(Self::Wasm {
            path: path.to_path_buf(),
            runner: Box::new(runner),
        })
    }

    pub fn new_native(config: SocConfig) -> Self {
        let mut board = Box::new(VirtualBoard::new(config));
        let mut os = Box::new(StarterOs::new());
        os.init(board.as_mut());
        Self::Native {
            board,
            os,
            initialized: true,
        }
    }

    pub fn mode_name(&self) -> &'static str {
        match self {
            Self::Wasm { .. } => "WASM Deterministic Xtensa-LX7 Cycle VM",
            Self::Native { .. } => "Native Rust HAL (Calibrated CPU + Exact Bus Physics)",
        }
    }

    pub fn wasm_path(&self) -> Option<&Path> {
        match self {
            Self::Wasm { path, .. } => Some(path.as_path()),
            Self::Native { .. } => None,
        }
    }

    pub fn display_firmware_name(&self) -> String {
        match self {
            Self::Wasm { path, .. } => path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "guest.wasm".to_string()),
            Self::Native { .. } => "native-starter".to_string(),
        }
    }

    pub fn board(&self) -> &VirtualBoard {
        match self {
            Self::Wasm { runner, .. } => runner.board(),
            Self::Native { board, .. } => board.as_ref(),
        }
    }

    pub fn board_mut(&mut self) -> &mut VirtualBoard {
        match self {
            Self::Wasm { runner, .. } => runner.board_mut(),
            Self::Native { board, .. } => board.as_mut(),
        }
    }

    /// Hot-reload the guest `.wasm` binary while preserving QSPI/Wi-Fi/BLE hardware settings.
    pub fn reload(&mut self) -> Result<(), String> {
        let cfg = self.board().config.clone();
        match self {
            Self::Wasm { path, .. } => {
                let p = path.clone();
                *self = Self::new_wasm(&p, cfg)?;
                Ok(())
            }
            Self::Native { .. } => {
                *self = Self::new_native(cfg);
                Ok(())
            }
        }
    }

    /// Execute one simulated ESP32-S3 OS frame and return full hardware telemetry.
    pub fn step_frame(&mut self) -> Result<FrameMetrics, String> {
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
                // Convert host execution time into calibrated 240 MHz Xtensa cycles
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
