//! Entry point for `espsim`: Interactive 3D Multi-Device Studio Simulator + Headless AI-Agent CLI.

mod gui;
mod headless;
mod runner;
mod ui;

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use esp32s3_soc::SocConfig;
use gui::GuiRenderer;
use headless::{run_headless, HeadlessOptions};
use runner::EmulatorRunner;

struct StderrLogger;

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            eprintln!("[{} {}] {}", record.level(), record.target(), record.args());
        }
    }

    fn flush(&self) {}
}

static LOGGER: StderrLogger = StderrLogger;

#[derive(Parser)]
#[command(
    name = "espsim",
    about = "1:1 hardware-constrained simulator & SDK for Waveshare ESP32-S3-Touch-AMOLED-1.75C"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Launch the interactive 3D circular AMOLED Multi-Device Studio simulator with live 60 FPS profiler.
    Gui {
        /// Path to compiled `wasm32-unknown-unknown` Rust OS `.wasm` binary.
        /// If omitted, auto-loads `target/wasm32-unknown-unknown/release/os_starter.wasm` if present.
        #[arg(long)]
        wasm: Option<PathBuf>,
        /// Force native Rust OS runner instead of WASM deterministic cycle VM.
        #[arg(long)]
        native: bool,
        /// CO5300 QSPI bus clock in MHz (80 or 40).
        #[arg(long, default_value_t = 80)]
        qspi_mhz: u32,
        /// Enable ESP32-S3 2.4 GHz Wi-Fi at boot (-72 KB SRAM + Core 0 ISR jitter).
        #[arg(long)]
        wifi: bool,
        /// Enable ESP32-S3 Bluetooth 5 LE at boot (-42 KB SRAM + BLE ISR).
        #[arg(long)]
        ble: bool,
        /// Enable dual-core parallel rendering scaling.
        #[arg(long)]
        dual_core: bool,
        /// Graphics backend: `wgpu` (DirectX 12 / Vulkan, default) or `glow` (OpenGL).
        #[arg(long, default_value = "wgpu")]
        renderer: String,
    },
    /// Run headless deterministic simulation for AI agents, screenshots, and 60 FPS CI assertions.
    Run {
        /// Path to compiled `wasm32-unknown-unknown` Rust OS `.wasm` binary.
        #[arg(long)]
        wasm: Option<PathBuf>,
        /// Force native Rust OS runner instead of WASM deterministic cycle VM.
        #[arg(long)]
        native: bool,
        /// Number of simulated frames to execute.
        #[arg(long, default_value_t = 60)]
        frames: u64,
        /// Optional JSON scenario file injecting touch gestures, buttons, 3D IMU poses, and screenshots.
        #[arg(long)]
        scenario: Option<PathBuf>,
        /// Directory where PNG screenshots will be saved.
        #[arg(long)]
        screenshot_dir: Option<PathBuf>,
        /// Path to save the machine-readable JSON performance & bottleneck report.
        #[arg(long)]
        report: Option<PathBuf>,
        /// CO5300 QSPI bus clock in MHz (80 or 40).
        #[arg(long, default_value_t = 80)]
        qspi_mhz: u32,
        /// Enable ESP32-S3 2.4 GHz Wi-Fi at boot.
        #[arg(long)]
        wifi: bool,
        /// Enable ESP32-S3 Bluetooth 5 LE at boot.
        #[arg(long)]
        ble: bool,
        /// Enable dual-core parallel rendering scaling.
        #[arg(long)]
        dual_core: bool,
        /// Exit with error code 1 if average FPS drops below this threshold.
        #[arg(long)]
        assert_min_fps: Option<f64>,
        /// Exit with error code 1 if total tearing events exceed this threshold.
        #[arg(long)]
        assert_max_tears: Option<u64>,
    },
}

fn resolve_runner(
    wasm: Option<PathBuf>,
    force_native: bool,
    cfg: SocConfig,
) -> Result<EmulatorRunner, String> {
    if force_native {
        return Ok(EmulatorRunner::new_native(cfg));
    }
    if let Some(path) = wasm {
        return EmulatorRunner::new_wasm(&path, cfg);
    }
    // Auto-discover built starter OS WASM guest (both from repo root and relative to espsim.exe)!
    let mut default_paths = vec![
        PathBuf::from("target/wasm32-unknown-unknown/release-guest/os_starter.wasm"),
        PathBuf::from("target/wasm32-unknown-unknown/release/os_starter.wasm"),
        PathBuf::from("target/wasm32-unknown-unknown/debug/os_starter.wasm"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(target_dir) = exe.parent().and_then(|p| p.parent()) {
            default_paths
                .push(target_dir.join("wasm32-unknown-unknown/release-guest/os_starter.wasm"));
            default_paths.push(target_dir.join("wasm32-unknown-unknown/release/os_starter.wasm"));
        }
    }
    for p in default_paths {
        if p.exists() {
            println!(
                "[SIM] Auto-loaded deterministic WASM guest: {}",
                p.display()
            );
            return EmulatorRunner::new_wasm(&p, cfg);
        }
    }
    println!("[SIM] No .wasm guest found; falling back to native starter OS (build WASM with `cargo build -p os-starter --target wasm32-unknown-unknown --profile release-guest`).");
    Ok(EmulatorRunner::new_native(cfg))
}

fn main() {
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(log::LevelFilter::Warn);

    let cli = Cli::parse();
    let result = match cli.command {
        None => {
            let cfg = SocConfig::default();
            resolve_runner(None, false, cfg).and_then(|r| gui::launch_gui(r, GuiRenderer::Wgpu))
        }
        Some(Commands::Gui {
            wasm,
            native,
            qspi_mhz,
            wifi,
            ble,
            dual_core,
            renderer,
        }) => {
            let cfg = SocConfig {
                qspi_clock_mhz: qspi_mhz,
                dual_core_enabled: dual_core,
                wifi_enabled_default: wifi,
                ble_enabled_default: ble,
                ..Default::default()
            };
            let gui_renderer = if renderer.eq_ignore_ascii_case("glow") {
                GuiRenderer::Glow
            } else {
                GuiRenderer::Wgpu
            };
            resolve_runner(wasm, native, cfg).and_then(|r| gui::launch_gui(r, gui_renderer))
        }
        Some(Commands::Run {
            wasm,
            native,
            frames,
            scenario,
            screenshot_dir,
            report,
            qspi_mhz,
            wifi,
            ble,
            dual_core,
            assert_min_fps,
            assert_max_tears,
        }) => {
            let cfg = SocConfig {
                qspi_clock_mhz: qspi_mhz,
                dual_core_enabled: dual_core,
                wifi_enabled_default: wifi,
                ble_enabled_default: ble,
                deterministic_rtc: true,
                ..Default::default()
            };
            resolve_runner(wasm, native, cfg).and_then(|mut runner| {
                run_headless(
                    &mut runner,
                    &HeadlessOptions {
                        frames,
                        scenario_path: scenario,
                        screenshot_dir,
                        report_path: report,
                        assert_min_fps,
                        assert_max_tears,
                    },
                )
            })
        }
    };

    if let Err(err) = result {
        eprintln!("ERROR: {err}");
        std::process::exit(1);
    }
}
