//! Headless CLI & deterministic JSON scenario runner for AI coding agents and CI benchmarks.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use waveshare_175c_hal::types::{TouchPoint, TouchState};

use crate::runner::EmulatorRunner;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scenario {
    pub name: String,
    pub events: Vec<ScenarioEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScenarioEvent {
    pub frame: u64,
    pub action: ScenarioAction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScenarioAction {
    Tap {
        x: u16,
        y: u16,
        #[serde(default = "default_tap_frames")]
        duration_frames: u64,
    },
    Swipe {
        x0: u16,
        y0: u16,
        x1: u16,
        y1: u16,
        #[serde(default = "default_swipe_frames")]
        duration_frames: u64,
    },
    ButtonPress {
        button: String, // "boot" or "pwr"
    },
    ImuPose {
        pitch: f32,
        roll: f32,
        yaw: f32,
    },
    ImuShake,
    ImuWristRaise,
    SetQspiMhz {
        mhz: u32,
    },
    SetWifi {
        enabled: bool,
    },
    SetBle {
        enabled: bool,
    },
    BleSend {
        text: String,
    },
    Screenshot {
        name: String,
        #[serde(default = "default_true")]
        circular: bool,
    },
}

fn default_tap_frames() -> u64 {
    3
}
fn default_swipe_frames() -> u64 {
    6
}
fn default_true() -> bool {
    true
}

struct ActiveGesture {
    start_frame: u64,
    end_frame: u64,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

pub struct HeadlessOptions {
    pub frames: u64,
    pub scenario_path: Option<PathBuf>,
    pub screenshot_dir: Option<PathBuf>,
    pub report_path: Option<PathBuf>,
    pub assert_min_fps: Option<f64>,
    pub assert_max_tears: Option<u64>,
}

pub fn run_headless(runner: &mut EmulatorRunner, opts: &HeadlessOptions) -> Result<(), String> {
    let scenario: Option<Scenario> = match &opts.scenario_path {
        Some(p) => {
            let text = std::fs::read_to_string(p)
                .map_err(|e| format!("Failed to read scenario '{}': {e}", p.display()))?;
            let sc: Scenario = serde_json::from_str(&text)
                .map_err(|e| format!("Invalid scenario JSON '{}': {e}", p.display()))?;
            Some(sc)
        }
        None => None,
    };

    runner.board_mut().record_all_frames = true;
    let mut active_gesture: Option<ActiveGesture> = None;

    for frame in 0..opts.frames {
        // Trigger any scenario events scheduled for this frame
        if let Some(sc) = &scenario {
            for ev in &sc.events {
                if ev.frame == frame {
                    match &ev.action {
                        ScenarioAction::Tap {
                            x,
                            y,
                            duration_frames,
                        } => {
                            active_gesture = Some(ActiveGesture {
                                start_frame: frame,
                                end_frame: frame + (*duration_frames).max(1),
                                x0: *x as f32,
                                y0: *y as f32,
                                x1: *x as f32,
                                y1: *y as f32,
                            });
                        }
                        ScenarioAction::Swipe {
                            x0,
                            y0,
                            x1,
                            y1,
                            duration_frames,
                        } => {
                            active_gesture = Some(ActiveGesture {
                                start_frame: frame,
                                end_frame: frame + (*duration_frames).max(2),
                                x0: *x0 as f32,
                                y0: *y0 as f32,
                                x1: *x1 as f32,
                                y1: *y1 as f32,
                            });
                        }
                        ScenarioAction::ButtonPress { button } => {
                            let b = runner.board_mut();
                            if button.eq_ignore_ascii_case("boot") {
                                b.buttons.boot_just_pressed = true;
                            } else if button.eq_ignore_ascii_case("pwr") {
                                b.buttons.pwr_just_pressed = true;
                            }
                        }
                        ScenarioAction::ImuPose { pitch, roll, yaw } => {
                            let imu = &mut runner.board_mut().imu;
                            imu.pitch_deg = *pitch;
                            imu.roll_deg = *roll;
                            imu.yaw_deg = *yaw;
                        }
                        ScenarioAction::ImuShake => {
                            runner.board_mut().imu.trigger_shake();
                        }
                        ScenarioAction::ImuWristRaise => {
                            runner.board_mut().imu.trigger_wrist_raise();
                        }
                        ScenarioAction::SetQspiMhz { mhz } => {
                            runner.board_mut().display.qspi_clock_mhz = *mhz;
                        }
                        ScenarioAction::SetWifi { enabled } => {
                            use waveshare_175c_hal::BoardHal;
                            runner.board_mut().wifi_set_enabled(*enabled);
                        }
                        ScenarioAction::SetBle { enabled } => {
                            use waveshare_175c_hal::BoardHal;
                            runner.board_mut().ble_set_enabled(*enabled);
                        }
                        ScenarioAction::BleSend { text } => {
                            runner.board_mut().inject_ble_rx(text.as_bytes());
                        }
                        ScenarioAction::Screenshot { .. } => {}
                    }
                }
            }
        }

        // Update CST9217 touch state from active gesture
        if let Some(g) = &active_gesture {
            if frame < g.end_frame {
                let t = ((frame - g.start_frame) as f32) / ((g.end_frame - g.start_frame) as f32);
                let x = (g.x0 + (g.x1 - g.x0) * t).clamp(0.0, 465.0) as u16;
                let y = (g.y0 + (g.y1 - g.y0) * t).clamp(0.0, 465.0) as u16;
                runner.board_mut().touch = TouchState {
                    count: 1,
                    points: [
                        TouchPoint {
                            active: true,
                            id: 0,
                            x,
                            y,
                        },
                        TouchPoint::default(),
                    ],
                };
            } else {
                runner.board_mut().touch = TouchState::default();
                active_gesture = None;
            }
        }

        runner.step_frame()?;

        // Capture any screenshots scheduled after this frame renders
        if let Some(sc) = &scenario {
            for ev in &sc.events {
                if ev.frame == frame {
                    if let ScenarioAction::Screenshot { name, circular } = &ev.action {
                        let out_dir = opts
                            .screenshot_dir
                            .as_deref()
                            .unwrap_or_else(|| Path::new("out/screenshots"));
                        let full_path = out_dir.join(name);
                        runner.board().display.save_png(&full_path, *circular)?;
                        println!("[SCREENSHOT] Saved {}", full_path.display());
                    }
                }
            }
        }
    }

    // Also save final frame screenshot if screenshot_dir was specified and no scenario screenshots ran
    if let Some(dir) = &opts.screenshot_dir {
        if scenario.is_none() {
            let final_path = dir.join("final_frame.png");
            runner.board().display.save_png(&final_path, true)?;
            println!("[SCREENSHOT] Saved {}", final_path.display());
        }
    }

    let report = runner.board().build_perf_report(runner.mode_name());

    if let Some(report_path) = &opts.report_path {
        if let Some(parent) = report_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
        std::fs::write(report_path, json).map_err(|e| e.to_string())?;
        println!("[REPORT] Wrote JSON report to {}", report_path.display());
    }

    // Print concise human + agent summary to stdout
    println!("================================================================");
    println!("Waveshare ESP32-S3-Touch-AMOLED-1.75C — Headless Run Summary");
    println!("Mode:          {}", report.execution_mode);
    println!("QSPI Clock:    {} MHz", report.bus.qspi_clock_mhz);
    println!(
        "Frames:        {} ({:.1} ms virtual time)",
        report.summary.frames_simulated, report.summary.total_virtual_time_ms
    );
    println!(
        "FPS:           avg {:.2} | min {:.2} | avg {:.2} ms | p95 {:.2} ms | max {:.2} ms",
        report.summary.avg_fps,
        report.summary.min_fps,
        report.summary.avg_frame_ms,
        report.summary.p95_frame_ms,
        report.summary.max_frame_ms
    );
    println!(
        "60Hz Drops:    {} | Tearing Events: {} | 60FPS Budget: {}",
        report.summary.dropped_frames_60hz,
        report.summary.total_tearing_events,
        if report.summary.budget_60fps_pass {
            "PASS"
        } else {
            "FAIL"
        }
    );
    println!(
        "Avg Cycles:    total={} (ALU={}, MulDiv={}, f32={}, f64_soft={}, Branch={}, SRAM={}, PSRAM_stall={}, Radio={})",
        report.avg_cycles_per_frame.total(),
        report.avg_cycles_per_frame.alu_cycles,
        report.avg_cycles_per_frame.muldiv_cycles,
        report.avg_cycles_per_frame.fpu_f32_cycles,
        report.avg_cycles_per_frame.f64_softfloat_cycles,
        report.avg_cycles_per_frame.branch_cycles,
        report.avg_cycles_per_frame.sram_mem_cycles,
        report.avg_cycles_per_frame.psram_stall_cycles,
        report.avg_cycles_per_frame.radio_isr_cycles,
    );
    println!(
        "Memory Peak:   SRAM {}/{} KB (OOM={}) | PSRAM {}/{} KB (DCache hit {:.1}%)",
        report.memory.sram_peak_bytes / 1024,
        report.memory.sram_total_bytes / 1024,
        report.memory.sram_oom_faults,
        report.memory.psram_peak_bytes / 1024,
        report.memory.psram_total_bytes / 1024,
        report.bus.psram_cache_hit_rate * 100.0
    );
    if !report.bottlenecks.is_empty() {
        println!("Bottlenecks Detected:");
        for b in &report.bottlenecks {
            println!("  - {b}");
        }
    }
    println!("================================================================");

    // Enforce CI / Agent assertions if requested
    if let Some(min_fps) = opts.assert_min_fps {
        if report.summary.avg_fps < min_fps {
            return Err(format!(
                "ASSERTION FAILED: avg_fps {:.2} < required {:.2}",
                report.summary.avg_fps, min_fps
            ));
        }
    }
    if let Some(max_tears) = opts.assert_max_tears {
        if report.summary.total_tearing_events > max_tears {
            return Err(format!(
                "ASSERTION FAILED: tearing_events {} > max allowed {}",
                report.summary.total_tearing_events, max_tears
            ));
        }
    }

    Ok(())
}
