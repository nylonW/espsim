//! Full-bleed minimalist desktop GUI for the Waveshare ESP32-S3-Touch-AMOLED-1.75C emulator.
//!
//! Layout (matches the wireframe):
//! - Full-bleed animated ambient mesh-gradient canvas (no sidebars, no top bar)
//! - Dead-center circular 1.75C AMOLED watch hero with a tiny scene pill above it
//! - Top-right floating glass inspector card (collapsible to a compact KPI pill)
//! - Bottom-center floating glass icon dock with quick actions
//! - True 1:1 wall-clock pacing so CPU/QSPI/PSRAM overload visibly stutters like real hardware

use std::time::Instant;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Id, LayerId, Margin, Order, Pos2,
    Rect, Sense, Stroke, StrokeKind, Vec2,
};
use waveshare_175c_hal::hw::{FRAME_PERIOD_US, INTERNAL_SRAM_BYTES, PSRAM_BYTES};
use waveshare_175c_hal::types::{BleState, WifiState};
use waveshare_175c_hal::BoardHal;

use crate::runner::EmulatorRunner;
use crate::ui::graphics::{self, Icon};
use crate::ui::imu_3d::draw_imu_3d_rig;
use crate::ui::theme;
use crate::ui::watch_stage::WatchSurfaceRenderer;

// ── Layout metrics ──
const EDGE_MARGIN: f32 = 20.0;
const CARD_WIDTH: f32 = 310.0;
const CARD_PAD: f32 = 16.0;
const CARD_MAX_H: f32 = 520.0;
const CARD_RADIUS: f32 = 20.0;
const DOCK_BOTTOM: f32 = 22.0;
const DOCK_RADIUS: f32 = 26.0;
const DOCK_BTN: f32 = 40.0;
const FRAME_BUDGET_MS: f32 = FRAME_PERIOD_US as f32 / 1000.0;
const SAMPLE_WINDOW: usize = 120;

// ── Design tokens (sourced from `ui::theme`) ──
const TXT_1: Color32 = theme::TEXT_PRIMARY;
const TXT_2: Color32 = theme::TEXT_SECONDARY;
const TXT_3: Color32 = theme::TEXT_TERTIARY;
const HAIRLINE: Color32 = theme::HAIRLINE;
const BLUE: Color32 = theme::ACCENT_BLUE;
const CYAN: Color32 = theme::ACCENT_CYAN;
const MINT: Color32 = theme::ACCENT_MINT;
const AMBER: Color32 = theme::ACCENT_AMBER;
const CORAL: Color32 = theme::ACCENT_CORAL;
const VIOLET: Color32 = theme::ACCENT_VIOLET;

fn font_regular(size: f32) -> FontId {
    FontId::proportional(size)
}

fn font_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

fn font_semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

fn font_mono(size: f32) -> FontId {
    FontId::monospace(size)
}

fn rich(text: impl Into<String>, font: FontId, color: Color32) -> egui::RichText {
    egui::RichText::new(text).font(font).color(color)
}

fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(
        l(a.r(), b.r()),
        l(a.g(), b.g()),
        l(a.b(), b.b()),
        l(a.a(), b.a()),
    )
}

fn fps_color(fps: f64) -> Color32 {
    if fps >= 58.0 {
        MINT
    } else if fps >= 29.0 {
        AMBER
    } else {
        CORAL
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InspectorTab {
    Perf,
    Motion3D,
    Radio,
    Log,
}

impl InspectorTab {
    const ALL: [InspectorTab; 4] = [Self::Perf, Self::Motion3D, Self::Radio, Self::Log];

    fn label(self) -> &'static str {
        match self {
            Self::Perf => "Perf",
            Self::Motion3D => "3D",
            Self::Radio => "Radio",
            Self::Log => "Log",
        }
    }
}

pub struct EmulatorApp {
    runner: EmulatorRunner,
    watch: WatchSurfaceRenderer,
    started_at: Instant,

    // Playback & pacing
    paused: bool,
    realtime_pacing: bool,
    last_wall_tick: Instant,
    virtual_budget_us: f64,

    // UI state
    inspector_expanded: bool,
    active_tab: InspectorTab,
    circular_mask: bool,
    show_tear_overlay: bool,
    ble_input_text: String,
    toast_text: String,
    toast_at: Option<Instant>,

    // Cached telemetry
    frame_samples: Vec<f32>,
    bottlenecks: Vec<String>,
    bottlenecks_at: Option<Instant>,
}

impl EmulatorApp {
    pub fn new(mut runner: EmulatorRunner) -> Self {
        let _ = runner.step_frame();
        Self {
            runner,
            watch: WatchSurfaceRenderer::new(),
            started_at: Instant::now(),
            paused: false,
            realtime_pacing: true,
            last_wall_tick: Instant::now(),
            virtual_budget_us: 0.0,
            inspector_expanded: true,
            active_tab: InspectorTab::Perf,
            circular_mask: true,
            show_tear_overlay: true,
            ble_input_text: "Hello from iPhone".to_string(),
            toast_text: String::new(),
            toast_at: None,
            frame_samples: Vec::with_capacity(SAMPLE_WINDOW),
            bottlenecks: Vec::new(),
            bottlenecks_at: None,
        }
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.toast_text = text.into();
        self.toast_at = Some(Instant::now());
    }

    fn wake_frame_budget(&mut self) {
        if self.virtual_budget_us < 1.0 {
            self.virtual_budget_us = 1.0;
        }
    }

    fn step_realtime(&mut self) {
        let now = Instant::now();
        let wall_dt_us = now
            .duration_since(self.last_wall_tick)
            .as_secs_f64()
            .min(0.1)
            * 1_000_000.0;
        self.last_wall_tick = now;

        if self.paused {
            return;
        }

        if !self.realtime_pacing {
            if let Err(e) = self.runner.step_frame() {
                self.toast(format!("Error: {e}"));
                self.paused = true;
            }
            return;
        }

        self.virtual_budget_us = (self.virtual_budget_us + wall_dt_us).min(80_000.0);
        let mut steps = 0;
        while self.virtual_budget_us > 0.0 && steps < 3 {
            match self.runner.step_frame() {
                Ok(m) => {
                    self.virtual_budget_us -= m.frame_time_ms * 1000.0;
                    if self.virtual_budget_us < -350_000.0 {
                        self.virtual_budget_us = -350_000.0;
                    }
                    steps += 1;
                }
                Err(e) => {
                    self.toast(format!("Error: {e}"));
                    self.paused = true;
                    break;
                }
            }
        }
    }

    fn refresh_telemetry(&mut self) {
        let hist = &self.runner.board().history;
        let skip = hist.len().saturating_sub(SAMPLE_WINDOW);
        self.frame_samples.clear();
        self.frame_samples
            .extend(hist.iter().skip(skip).map(|m| m.frame_time_ms as f32));

        // The perf report clones the history, so refresh bottleneck callouts at 2 Hz only.
        let stale = self
            .bottlenecks_at
            .map(|t| t.elapsed().as_secs_f32() > 0.5)
            .unwrap_or(true);
        if stale {
            self.bottlenecks = self
                .runner
                .board()
                .build_perf_report(self.runner.mode_name())
                .bottlenecks;
            self.bottlenecks_at = Some(Instant::now());
        }
    }

    fn rolling_fps_and_ms(&self) -> (f64, f64) {
        let hist = &self.runner.board().history;
        let n = hist.len().min(30);
        if n == 0 {
            return (60.0, FRAME_BUDGET_MS as f64);
        }
        let avg_ms = hist
            .iter()
            .rev()
            .take(n)
            .map(|m| m.frame_time_ms)
            .sum::<f64>()
            / n as f64;
        let avg_fps = if avg_ms > 0.0 { 1000.0 / avg_ms } else { 0.0 };
        (avg_fps, avg_ms)
    }

    fn last_tears(&self) -> u64 {
        self.runner
            .board()
            .history
            .back()
            .map(|m| m.tearing_events as u64)
            .unwrap_or(0)
    }

    // ── Actions shared by the dock, the inspector and keyboard shortcuts ──

    fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        self.last_wall_tick = Instant::now();
    }

    fn step_single(&mut self) {
        self.paused = true;
        if let Err(e) = self.runner.step_frame() {
            self.toast(format!("Error: {e}"));
        }
    }

    fn next_scene(&mut self) {
        self.runner.board_mut().buttons.boot_just_pressed = true;
        self.wake_frame_budget();
    }

    fn set_wifi(&mut self, on: bool) {
        self.runner.board_mut().wifi_set_enabled(on);
        if on {
            self.runner
                .board_mut()
                .wifi_connect("ESP32_Lab_2.4G", "demo");
        }
        self.toast(if on {
            "Wi-Fi 2.4 GHz on · -72 KB SRAM"
        } else {
            "Wi-Fi off"
        });
    }

    fn set_ble(&mut self, on: bool) {
        self.runner.board_mut().ble_set_enabled(on);
        if on {
            self.runner
                .board_mut()
                .ble_set_advertising(true, "Waveshare-1.75C");
        }
        self.toast(if on {
            "BLE 5.0 on · -42 KB SRAM"
        } else {
            "BLE off"
        });
    }

    fn set_qspi(&mut self, mhz: u32) {
        self.runner.board_mut().display.qspi_clock_mhz = mhz;
        self.toast(format!("CO5300 QSPI @ {mhz} MHz"));
    }

    fn reload_os(&mut self) {
        match self.runner.reload() {
            Ok(()) => {
                let _ = self.runner.step_frame();
                self.toast("Reloaded OS");
            }
            Err(e) => self.toast(format!("Reload failed: {e}")),
        }
    }

    fn snapshot(&mut self) {
        let path = std::path::PathBuf::from(format!(
            "out/snapshot_f{}.png",
            self.runner.board().frame_index
        ));
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let res = self
            .runner
            .board()
            .display
            .save_png(&path, self.circular_mask);
        match res {
            Ok(()) => self.toast(format!("Saved {}", path.display())),
            Err(e) => self.toast(format!("PNG error: {e}")),
        }
    }

    // ── Canvas: background, watermark, watch hero, scene pill, toast ──

    fn draw_canvas(&mut self, ui: &mut egui::Ui, fps: f64) {
        let full = ui.max_rect();
        let ctx = ui.ctx().clone();
        let health = (fps / 60.0).clamp(0.0, 1.0) as f32;
        graphics::draw_ambient_mesh_bg(
            ui.painter(),
            full,
            self.started_at.elapsed().as_secs_f64(),
            health,
        );

        // Top-left minimal watermark + live status dot
        {
            let painter = ui.painter();
            let dot = Pos2::new(full.left() + 28.0, full.top() + 30.0);
            let col = fps_color(fps);
            painter.circle_filled(dot, 7.0, with_alpha(col, 34));
            painter.circle_filled(dot, 3.5, col);
            painter.text(
                Pos2::new(dot.x + 12.0, dot.y),
                Align2::LEFT_CENTER,
                "ESP32-S3 · 1.75C",
                font_medium(12.5),
                TXT_2,
            );
        }

        // Dead-center watch, sized to keep generous breathing room around the floating chrome
        let expanded_t = ctx.animate_bool_with_time(
            Id::new("inspector_expanded_anim"),
            self.inspector_expanded,
            0.25,
        );
        let side_reserve = egui::lerp(130.0..=CARD_WIDTH + EDGE_MARGIN * 2.0, expanded_t);
        let vert_room = full.height() - 2.0 * 104.0;
        let horiz_room = full.width() - 2.0 * side_reserve;
        let diameter = (vert_room.min(horiz_room) / 1.18).clamp(240.0, 430.0);
        let center = full.center();

        // Tiny scene pill tucked above the watch
        let label = self.runner.board().debug_label.clone();
        if !label.is_empty() {
            let galley = ui.painter().layout_no_wrap(label, font_medium(11.5), TXT_2);
            let size = galley.size() + Vec2::new(24.0, 10.0);
            let pill_center =
                Pos2::new(center.x, center.y - diameter * 0.5 - diameter * 0.08 - 30.0);
            let rect = Rect::from_center_size(pill_center, size);
            graphics::draw_glass_surface(ui.painter(), rect, size.y * 0.5, 120);
            ui.painter()
                .galley(rect.center() - galley.size() * 0.5, galley, TXT_2);
        }

        let interaction =
            self.watch
                .draw_watch_hero(ui, &mut self.runner, center, diameter, self.circular_mask);
        if interaction.woke || interaction.boot_clicked || interaction.pwr_clicked {
            self.wake_frame_budget();
        }

        // Transient toast above the dock
        if let Some(at) = self.toast_at {
            let age = at.elapsed().as_secs_f32();
            if age < 2.8 && !self.toast_text.is_empty() {
                let fade =
                    (1.0 - ((age - 2.2) / 0.6).clamp(0.0, 1.0)) * (age / 0.15).clamp(0.0, 1.0);
                let txt_col = with_alpha(TXT_1, (235.0 * fade) as u8);
                let galley = ui.painter().layout_no_wrap(
                    self.toast_text.clone(),
                    font_medium(12.0),
                    txt_col,
                );
                let size = galley.size() + Vec2::new(28.0, 14.0);
                let y = full.bottom() - DOCK_BOTTOM - DOCK_RADIUS * 2.0 - 18.0 - size.y * 0.5
                    + (1.0 - fade) * 6.0;
                let rect = Rect::from_center_size(Pos2::new(center.x, y), size);
                graphics::draw_glass_surface(
                    ui.painter(),
                    rect,
                    size.y * 0.5,
                    (150.0 * fade) as u8,
                );
                ui.painter()
                    .galley(rect.center() - galley.size() * 0.5, galley, txt_col);
            } else {
                self.toast_at = None;
            }
        }
    }

    // ── Top-right floating glass inspector (collapsible) ──

    fn draw_inspector(&mut self, ctx: &egui::Context, fps: f64, avg_ms: f64) {
        if !self.inspector_expanded {
            let area = egui::Area::new(Id::new("inspector_kpi_pill"))
                .anchor(Align2::RIGHT_TOP, Vec2::new(-EDGE_MARGIN, EDGE_MARGIN))
                .order(Order::Foreground);
            let res = area.show(ctx, |ui| {
                egui::Frame::NONE
                    .inner_margin(Margin::symmetric(14, 9))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (dot_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                            let col = fps_color(fps);
                            ui.painter()
                                .circle_filled(dot_rect.center(), 6.0, with_alpha(col, 40));
                            ui.painter().circle_filled(dot_rect.center(), 3.5, col);
                            ui.label(rich(format!("{fps:.1} FPS"), font_semibold(13.0), TXT_1));
                            ui.label(rich(format!("· {avg_ms:.1}ms"), font_regular(12.5), TXT_2));
                            let (chev, _) =
                                ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            graphics::draw_icon(
                                ui.painter(),
                                chev.center(),
                                13.0,
                                Icon::ChevronDown,
                                TXT_2,
                            );
                        });
                    });
                ui.interact(ui.min_rect(), Id::new("kpi_pill_click"), Sense::click())
            });
            let rect = res.response.rect;
            let hover_t =
                ctx.animate_bool_with_time(Id::new("kpi_pill_hover"), res.inner.hovered(), 0.14);
            paint_glass_behind(
                ctx,
                "inspector_kpi_glass",
                rect,
                rect.height() * 0.5,
                185 + (35.0 * hover_t) as u8,
            );
            if res
                .inner
                .on_hover_text("Expand inspector")
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                self.inspector_expanded = true;
            }
            return;
        }

        let screen = ctx.screen_rect();
        let max_card_h = (screen.height() - EDGE_MARGIN - 110.0).clamp(260.0, CARD_MAX_H);
        let area = egui::Area::new(Id::new("inspector_card"))
            .anchor(Align2::RIGHT_TOP, Vec2::new(-EDGE_MARGIN, EDGE_MARGIN))
            .order(Order::Foreground);
        let res = area.show(ctx, |ui| {
            egui::Frame::NONE
                .inner_margin(Margin::same(CARD_PAD as i8))
                .show(ui, |ui| {
                    let inner_w = CARD_WIDTH - CARD_PAD * 2.0;
                    ui.set_width(inner_w);
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    self.draw_card_header(ui, fps, avg_ms);
                    ui.add_space(4.0);
                    let tab_labels = InspectorTab::ALL.map(|t| t.label());
                    let current = InspectorTab::ALL
                        .iter()
                        .position(|t| *t == self.active_tab)
                        .unwrap_or(0);
                    let picked = segmented(ui, "inspector_tabs", &tab_labels, current, 30.0);
                    self.active_tab = InspectorTab::ALL[picked];
                    ui.add_space(6.0);

                    let used = ui.min_rect().height();
                    let scroll_h = (max_card_h - CARD_PAD * 2.0 - used).max(120.0);
                    egui::ScrollArea::vertical()
                        .id_salt("inspector_scroll")
                        .max_height(scroll_h)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_width(inner_w - 8.0);
                            match self.active_tab {
                                InspectorTab::Perf => self.draw_tab_perf(ui),
                                InspectorTab::Motion3D => self.draw_tab_3d(ui),
                                InspectorTab::Radio => self.draw_tab_radio(ui),
                                InspectorTab::Log => self.draw_tab_log(ui),
                            }
                        });
                });
        });
        paint_glass_behind(
            ctx,
            "inspector_card_glass",
            res.response.rect,
            CARD_RADIUS,
            theme::GLASS_ALPHA,
        );
    }

    fn draw_card_header(&mut self, ui: &mut egui::Ui, fps: f64, avg_ms: f64) {
        let tears = self.last_tears();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(rich(
                format!("{fps:.1}"),
                font_semibold(30.0),
                fps_color(fps),
            ));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(5.0);
                ui.label(rich("FPS", font_medium(11.0), TXT_2));
                ui.label(rich(format!("{avg_ms:.2} ms"), font_regular(11.0), TXT_3));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_button(ui, "collapse_card", Icon::ChevronUp, 26.0, TXT_2)
                    .on_hover_text("Collapse to KPI pill")
                    .clicked()
                {
                    self.inspector_expanded = false;
                }
                if tears == 0 {
                    badge(ui, "0 tears", MINT);
                } else {
                    badge(ui, &format!("{tears} tear"), CORAL);
                }
            });
        });
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 62.0), Sense::hover());
        graphics::draw_smooth_frametime_curve(
            ui.painter(),
            rect,
            &self.frame_samples,
            FRAME_BUDGET_MS,
        );
    }

    fn draw_tab_perf(&mut self, ui: &mut egui::Ui) {
        if let Some(m) = self.runner.board().history.back().cloned() {
            ui.columns(3, |cols| {
                micro_tile(
                    &mut cols[0],
                    "CPU",
                    &format!("{:.2} ms", m.cpu_time_ms),
                    BLUE,
                );
                micro_tile(
                    &mut cols[1],
                    "QSPI",
                    &format!("{:.2} ms", m.qspi_dma_ms),
                    CYAN,
                );
                micro_tile(
                    &mut cols[2],
                    "Cycles",
                    &format!("{:.2}M", m.total_cycles as f64 / 1_000_000.0),
                    if m.total_cycles <= 4_000_000 {
                        TXT_1
                    } else {
                        CORAL
                    },
                );
            });

            ui.add_space(8.0);
            section_label(ui, "MEMORY");
            let sram_frac = m.sram_used_bytes as f32 / INTERNAL_SRAM_BYTES as f32;
            let (s0, s1) = if sram_frac > 0.92 {
                (AMBER, CORAL)
            } else {
                (BLUE, CYAN)
            };
            graphics::draw_slim_gradient_bar(
                ui,
                "Internal SRAM",
                &format!("{} / 512 KB", m.sram_used_bytes / 1024),
                sram_frac,
                s0,
                s1,
            );
            ui.add_space(4.0);
            let total_acc = m.psram_hits + m.psram_misses;
            let hit_pct = if total_acc > 0 {
                m.psram_hits as f64 / total_acc as f64 * 100.0
            } else {
                100.0
            };
            let psram_frac = m.psram_used_bytes as f32 / PSRAM_BYTES as f32;
            let (p0, p1) = if hit_pct < 80.0 && total_acc > 0 {
                (AMBER, CORAL)
            } else {
                (VIOLET, CYAN)
            };
            graphics::draw_slim_gradient_bar(
                ui,
                "Octal PSRAM",
                &format!("{} KB · DCache {:.0}%", m.psram_used_bytes / 1024, hit_pct),
                psram_frac,
                p0,
                p1,
            );
        }

        ui.add_space(8.0);
        section_label(ui, "SOC & DISPLAY BUS");
        ui.horizontal(|ui| {
            ui.label(rich("QSPI clock", font_regular(12.0), TXT_2));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mhz = self.runner.board().display.qspi_clock_mhz;
                let cur = if mhz >= 80 { 0 } else { 1 };
                ui.allocate_ui(Vec2::new(132.0, 24.0), |ui| {
                    let picked = segmented(ui, "qspi_seg", &["80 MHz", "40 MHz"], cur, 24.0);
                    if picked != cur {
                        self.set_qspi(if picked == 0 { 80 } else { 40 });
                    }
                });
            });
        });
        let mut dual = self.runner.board().config.dual_core_enabled;
        if toggle_row(
            ui,
            "dual_core",
            &mut dual,
            "Dual-Core LX7",
            "Parallel strip rendering",
        ) {
            self.runner.board_mut().config.dual_core_enabled = dual;
        }
        toggle_row(
            ui,
            "realtime",
            &mut self.realtime_pacing,
            "1:1 Real-Time",
            "Wall-clock paced like real hardware",
        );

        let f64_cycles = self
            .runner
            .board()
            .history
            .back()
            .map(|m| m.cycles.f64_softfloat_cycles)
            .unwrap_or(0);
        if f64_cycles > 50_000 || !self.bottlenecks.is_empty() {
            ui.add_space(8.0);
            section_label(ui, "BOTTLENECKS");
            if f64_cycles > 50_000 {
                callout(
                    ui,
                    &format!(
                        "Soft-float f64: {:.2}M cycles/frame (no f64 FPU on S3)",
                        f64_cycles as f64 / 1_000_000.0
                    ),
                    VIOLET,
                );
            }
            for b in self.bottlenecks.iter().take(3) {
                callout(ui, b, AMBER);
            }
        }
    }

    fn draw_tab_3d(&mut self, ui: &mut egui::Ui) {
        draw_imu_3d_rig(ui, &mut self.runner.board_mut().imu, 190.0);
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if chip(ui, "Wrist", false).clicked() {
                self.runner.board_mut().imu.trigger_wrist_raise();
            }
            if chip(ui, "Shake", false).clicked() {
                self.runner.board_mut().imu.trigger_shake();
            }
            let spin = self.runner.board().imu.auto_spin;
            if chip(ui, "Spin", spin).clicked() {
                self.runner.board_mut().imu.auto_spin = !spin;
            }
            if chip(ui, "Flat", false).clicked() {
                self.runner.board_mut().imu.reset_flat();
            }
        });
        ui.add_space(6.0);
        section_label(ui, "ORIENTATION");
        let imu = &mut self.runner.board_mut().imu;
        ui.spacing_mut().slider_width = 170.0;
        ui.add(egui::Slider::new(&mut imu.pitch_deg, -180.0..=180.0).text("Pitch"));
        ui.add(egui::Slider::new(&mut imu.roll_deg, -180.0..=180.0).text("Roll"));
        ui.add(egui::Slider::new(&mut imu.yaw_deg, -180.0..=180.0).text("Yaw"));
        let s = imu.sample();
        ui.add_space(4.0);
        ui.columns(2, |cols| {
            micro_tile(
                &mut cols[0],
                "Accel g",
                &format!("{:+.2} {:+.2} {:+.2}", s.ax, s.ay, s.az),
                CYAN,
            );
            micro_tile(
                &mut cols[1],
                "Gyro °/s",
                &format!("{:+.0} {:+.0} {:+.0}", s.gx, s.gy, s.gz),
                BLUE,
            );
        });
    }

    fn draw_tab_radio(&mut self, ui: &mut egui::Ui) {
        section_label(ui, "WIRELESS");
        let mut wifi_en = self.runner.board().radio.wifi_enabled;
        if toggle_row(
            ui,
            "wifi",
            &mut wifi_en,
            "Wi-Fi 2.4 GHz",
            "-72 KB SRAM · Core 0 ISR",
        ) {
            self.set_wifi(wifi_en);
        }
        if wifi_en {
            let ws = self.runner.board().radio.wifi_status;
            ui.label(rich(
                format!(
                    "{:?} · {} dBm · {}.{}.{}.{}",
                    ws.state, ws.rssi_dbm, ws.ip[0], ws.ip[1], ws.ip[2], ws.ip[3]
                ),
                font_mono(10.5),
                TXT_3,
            ));
        }

        let mut ble_en = self.runner.board().radio.ble_enabled;
        if toggle_row(ui, "ble", &mut ble_en, "BLE 5.0", "-42 KB SRAM · BLE ISR") {
            self.set_ble(ble_en);
        }
        if ble_en {
            let bs = self.runner.board().radio.ble_status;
            ui.label(rich(
                format!("{:?} · MTU {} · RX {}", bs.state, bs.mtu, bs.rx_pending),
                font_mono(10.5),
                TXT_3,
            ));
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.ble_input_text)
                        .desired_width(ui.available_width() - 62.0)
                        .hint_text("GATT message to watch"),
                );
                if chip(ui, "Send", true).clicked() {
                    let msg = self.ble_input_text.clone();
                    self.runner.board_mut().inject_ble_rx(msg.as_bytes());
                    self.toast("Sent BLE GATT packet");
                }
            });
            if bs.state != BleState::Connected && self.runner.board().radio.ble_peer_connected {
                self.runner.board_mut().radio.ble_status.state = BleState::Connected;
            }
        }

        ui.add_space(8.0);
        section_label(ui, "AXP2101 POWER");
        {
            let board = self.runner.board_mut();
            ui.spacing_mut().slider_width = 150.0;
            ui.horizontal(|ui| {
                ui.add(egui::Slider::new(&mut board.battery_pct, 0..=100).text("Battery %"));
            });
            toggle_row(
                ui,
                "usb_charging",
                &mut board.charging,
                "USB charging",
                "VBUS 5 V present",
            );
            let power_mw = board.history.back().map(|m| m.power_mw).unwrap_or(0);
            let wifi_up = board.radio.wifi_status.state == WifiState::Connected;
            ui.label(rich(
                format!(
                    "{power_mw} mW · brightness {}/255 · Wi-Fi {}",
                    board.display.brightness,
                    if wifi_up { "up" } else { "off" }
                ),
                font_regular(11.0),
                TXT_3,
            ));
        }

        ui.add_space(8.0);
        section_label(ui, "DISPLAY");
        toggle_row(
            ui,
            "circ_mask",
            &mut self.circular_mask,
            "Circular mask",
            "1.75\" round glass aperture",
        );
        if toggle_row(
            ui,
            "tear_line",
            &mut self.show_tear_overlay,
            "Tear line",
            "Highlight CO5300 tearing row",
        ) {
            self.watch.show_tear_line = self.show_tear_overlay;
        }
    }

    fn draw_tab_log(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(rich("UART0 · 115200", font_medium(12.0), TXT_2));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if chip(ui, "Clear", false).clicked() {
                    self.runner.board_mut().serial_log.clear();
                }
            });
        });
        ui.add_space(4.0);
        egui::Frame::NONE
            .fill(Color32::from_black_alpha(90))
            .corner_radius(CornerRadius::same(10))
            .stroke(Stroke::new(1.0_f32, HAIRLINE))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .id_salt("uart_console_scroll")
                    .max_height(300.0)
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for line in &self.runner.board().serial_log {
                            ui.label(rich(
                                line.as_str(),
                                font_mono(11.0),
                                Color32::from_rgb(176, 222, 196),
                            ));
                        }
                    });
            });
    }

    // ── Bottom-center floating quick-action icon dock ──

    fn draw_dock(&mut self, ctx: &egui::Context) {
        let area = egui::Area::new(Id::new("quick_dock"))
            .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -DOCK_BOTTOM))
            .order(Order::Foreground);
        let res = area.show(ctx, |ui| {
            let pad_y = ((DOCK_RADIUS * 2.0 - DOCK_BTN) * 0.5) as i8;
            egui::Frame::NONE
                .inner_margin(Margin::symmetric(12, pad_y))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;

                        let (icon, tip) = if self.paused {
                            (Icon::Play, "Play  (Space)")
                        } else {
                            (Icon::Pause, "Pause  (Space)")
                        };
                        if dock_button(ui, "dock_play", icon, tip, None, BLUE).clicked() {
                            self.toggle_pause();
                        }
                        if dock_button(
                            ui,
                            "dock_step",
                            Icon::StepForward,
                            "Step one frame",
                            None,
                            BLUE,
                        )
                        .clicked()
                        {
                            self.step_single();
                        }
                        if dock_button(
                            ui,
                            "dock_next",
                            Icon::NextScene,
                            "Next scene  (B)",
                            None,
                            BLUE,
                        )
                        .clicked()
                        {
                            self.next_scene();
                        }

                        dock_divider(ui);

                        let imu_open =
                            self.inspector_expanded && self.active_tab == InspectorTab::Motion3D;
                        if dock_button(
                            ui,
                            "dock_imu",
                            Icon::Cube3D,
                            "3D IMU rig",
                            imu_open.then_some(VIOLET),
                            VIOLET,
                        )
                        .clicked()
                        {
                            if imu_open {
                                self.inspector_expanded = false;
                            } else {
                                self.inspector_expanded = true;
                                self.active_tab = InspectorTab::Motion3D;
                            }
                        }
                        let wifi = self.runner.board().radio.wifi_enabled;
                        if dock_button(
                            ui,
                            "dock_wifi",
                            Icon::Wifi,
                            if wifi {
                                "Wi-Fi 2.4 GHz: on  (-72 KB SRAM)"
                            } else {
                                "Wi-Fi 2.4 GHz: off"
                            },
                            wifi.then_some(MINT),
                            MINT,
                        )
                        .clicked()
                        {
                            self.set_wifi(!wifi);
                        }
                        let ble = self.runner.board().radio.ble_enabled;
                        if dock_button(
                            ui,
                            "dock_ble",
                            Icon::Bluetooth,
                            if ble {
                                "BLE 5.0: on  (-42 KB SRAM)"
                            } else {
                                "BLE 5.0: off"
                            },
                            ble.then_some(CYAN),
                            CYAN,
                        )
                        .clicked()
                        {
                            self.set_ble(!ble);
                        }
                        let mhz = self.runner.board().display.qspi_clock_mhz;
                        let bolt_col = if mhz >= 80 { BLUE } else { AMBER };
                        if dock_button(
                            ui,
                            "dock_qspi",
                            Icon::Bolt,
                            if mhz >= 80 {
                                "QSPI 80 MHz · click for 40 MHz"
                            } else {
                                "QSPI 40 MHz · click for 80 MHz"
                            },
                            Some(bolt_col),
                            bolt_col,
                        )
                        .clicked()
                        {
                            self.set_qspi(if mhz >= 80 { 40 } else { 80 });
                        }

                        dock_divider(ui);

                        if dock_button(ui, "dock_reload", Icon::Reload, "Reload OS", None, BLUE)
                            .clicked()
                        {
                            self.reload_os();
                        }
                        if dock_button(ui, "dock_snap", Icon::Camera, "Snapshot PNG", None, BLUE)
                            .clicked()
                        {
                            self.snapshot();
                        }
                        let opts = self.inspector_expanded;
                        if dock_button(
                            ui,
                            "dock_opts",
                            Icon::Sliders,
                            if opts { "Hide options" } else { "Show options" },
                            opts.then_some(BLUE),
                            BLUE,
                        )
                        .clicked()
                        {
                            self.inspector_expanded = !opts;
                        }
                    });
                });
        });
        paint_glass_behind(
            ctx,
            "quick_dock_glass",
            res.response.rect,
            DOCK_RADIUS,
            theme::GLASS_ALPHA,
        );
    }
}

impl eframe::App for EmulatorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut woke = false;
        let typing = ctx.wants_keyboard_input();
        let (key_b, key_p, key_space) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::B),
                i.key_pressed(egui::Key::P),
                i.key_pressed(egui::Key::Space),
            )
        });
        if !typing {
            if key_b {
                self.runner.board_mut().buttons.boot_just_pressed = true;
                woke = true;
            }
            if key_p {
                self.runner.board_mut().buttons.pwr_just_pressed = true;
                woke = true;
            }
            if key_space {
                self.toggle_pause();
            }
        }
        if woke {
            self.wake_frame_budget();
        }

        self.step_realtime();
        self.refresh_telemetry();
        let (fps, avg_ms) = self.rolling_fps_and_ms();

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| self.draw_canvas(ui, fps));

        self.draw_inspector(ctx, fps, avg_ms);
        self.draw_dock(ctx);

        ctx.request_repaint();
    }
}

// ── Floating-chrome primitives ──

/// Paints a glass surface on a `Middle` layer so it sits above the canvas but beneath the
/// `Foreground` area whose content occupies `rect` (laid out earlier in the same frame).
fn paint_glass_behind(ctx: &egui::Context, layer: &str, rect: Rect, radius: f32, alpha: u8) {
    if rect.width() < 2.0 || rect.height() < 2.0 {
        return;
    }
    let painter = ctx.layer_painter(LayerId::new(Order::Middle, Id::new(layer)));
    graphics::draw_glass_surface(&painter, rect, radius, alpha);
}

fn dock_button(
    ui: &mut egui::Ui,
    id_salt: &str,
    icon: Icon,
    tooltip: &str,
    active: Option<Color32>,
    tint: Color32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(DOCK_BTN), Sense::click());
    let ctx = ui.ctx().clone();
    let hover_t = ctx.animate_value_with_time(
        Id::new(id_salt).with("hover"),
        if resp.hovered() { 1.0 } else { 0.0 },
        0.14,
    );
    let press = resp.is_pointer_button_down_on();
    let painter = ui.painter();
    let c = rect.center();

    if hover_t > 0.001 {
        painter.circle_filled(c, 19.0, with_alpha(tint, (26.0 * hover_t) as u8));
        painter.circle_filled(c, 16.0, Color32::from_white_alpha((14.0 * hover_t) as u8));
        painter.circle_stroke(
            c,
            16.0,
            Stroke::new(1.0_f32, Color32::from_white_alpha((22.0 * hover_t) as u8)),
        );
    }

    let base = match active {
        Some(col) => mix(col, Color32::WHITE, 0.15 * hover_t),
        None => mix(TXT_2, TXT_1, hover_t),
    };
    let size = if press { 16.5 } else { 18.0 };
    graphics::draw_icon(painter, c - Vec2::new(0.0, 1.0), size, icon, base);

    if let Some(col) = active {
        let dot = Pos2::new(c.x, rect.bottom() - 2.5);
        painter.circle_filled(dot, 4.0, with_alpha(col, 50));
        painter.circle_filled(dot, 1.8, col);
    }

    resp.on_hover_text(tooltip)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn dock_divider(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(9.0, DOCK_BTN), Sense::hover());
    let x = rect.center().x;
    ui.painter().line_segment(
        [
            Pos2::new(x, rect.top() + 10.0),
            Pos2::new(x, rect.bottom() - 10.0),
        ],
        Stroke::new(1.0_f32, HAIRLINE),
    );
}

fn icon_button(
    ui: &mut egui::Ui,
    id_salt: &str,
    icon: Icon,
    size: f32,
    color: Color32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let hover_t = ui.ctx().animate_value_with_time(
        Id::new(id_salt).with("hover"),
        if resp.hovered() { 1.0 } else { 0.0 },
        0.12,
    );
    if hover_t > 0.001 {
        ui.painter().circle_filled(
            rect.center(),
            size * 0.5,
            Color32::from_white_alpha((16.0 * hover_t) as u8),
        );
    }
    graphics::draw_icon(
        ui.painter(),
        rect.center(),
        size * 0.5,
        icon,
        mix(color, TXT_1, hover_t),
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Minimal segmented control with a smoothly sliding selection highlight. Returns the selection.
fn segmented(
    ui: &mut egui::Ui,
    id_salt: &str,
    labels: &[&str],
    selected: usize,
    height: f32,
) -> usize {
    let n = labels.len().max(1);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let id = Id::new(id_salt);
    let radius = (height * 0.5) as u8;
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        CornerRadius::same(radius),
        Color32::from_white_alpha(9),
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same(radius),
        Stroke::new(1.0_f32, HAIRLINE),
        StrokeKind::Inside,
    );

    let seg_w = rect.width() / n as f32;
    let mut picked = selected.min(n - 1);
    for i in 0..n {
        let seg = Rect::from_min_size(
            Pos2::new(rect.left() + seg_w * i as f32, rect.top()),
            Vec2::new(seg_w, height),
        );
        let resp = ui
            .interact(seg, id.with(i), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            picked = i;
        }
    }

    let anim = ui
        .ctx()
        .animate_value_with_time(id.with("slide"), picked as f32, 0.16);
    let hl = Rect::from_min_size(
        Pos2::new(rect.left() + seg_w * anim, rect.top()),
        Vec2::new(seg_w, height),
    )
    .shrink(2.5);
    let painter = ui.painter();
    painter.rect_filled(
        hl,
        CornerRadius::same(radius.saturating_sub(2)),
        Color32::from_white_alpha(26),
    );
    painter.rect_stroke(
        hl,
        CornerRadius::same(radius.saturating_sub(2)),
        Stroke::new(1.0_f32, Color32::from_white_alpha(30)),
        StrokeKind::Inside,
    );
    for (i, label) in labels.iter().enumerate() {
        let c = Pos2::new(rect.left() + seg_w * (i as f32 + 0.5), rect.center().y);
        let t = (1.0 - (anim - i as f32).abs()).clamp(0.0, 1.0);
        painter.text(
            c,
            Align2::CENTER_CENTER,
            *label,
            font_medium(12.0),
            mix(TXT_3, TXT_1, t),
        );
    }
    picked
}

/// iOS-style toggle row with an animated knob. Returns `true` when the value changed.
fn toggle_row(
    ui: &mut egui::Ui,
    id_salt: &str,
    value: &mut bool,
    title: &str,
    subtitle: &str,
) -> bool {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 36.0), Sense::click());
    let mut changed = false;
    if resp.clicked() {
        *value = !*value;
        changed = true;
    }
    let t = ui
        .ctx()
        .animate_bool_with_time(Id::new(id_salt).with("toggle"), *value, 0.16);
    let hover_t =
        ui.ctx()
            .animate_bool_with_time(Id::new(id_salt).with("hover"), resp.hovered(), 0.12);
    let painter = ui.painter();
    if hover_t > 0.001 {
        painter.rect_filled(
            rect.expand2(Vec2::new(4.0, 0.0)),
            CornerRadius::same(8),
            Color32::from_white_alpha((8.0 * hover_t) as u8),
        );
    }
    painter.text(
        Pos2::new(rect.left(), rect.center().y - 7.0),
        Align2::LEFT_CENTER,
        title,
        font_medium(12.5),
        TXT_1,
    );
    painter.text(
        Pos2::new(rect.left(), rect.center().y + 8.0),
        Align2::LEFT_CENTER,
        subtitle,
        font_regular(10.5),
        TXT_3,
    );
    let track = Rect::from_min_size(
        Pos2::new(rect.right() - 36.0, rect.center().y - 10.0),
        Vec2::new(36.0, 20.0),
    );
    let track_col = mix(Color32::from_white_alpha(24), BLUE, t);
    painter.rect_filled(track, CornerRadius::same(10), track_col);
    let knob_x = egui::lerp(track.left() + 10.0..=track.right() - 10.0, t);
    let knob = Pos2::new(knob_x, track.center().y);
    painter.circle_filled(
        knob + Vec2::new(0.0, 1.0),
        8.0,
        Color32::from_black_alpha(60),
    );
    painter.circle_filled(knob, 8.0, Color32::from_rgb(246, 247, 250));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    changed
}

fn chip(ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font_medium(11.5), TXT_1);
    let size = Vec2::new(galley.size().x + 22.0, 26.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hover_t = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("hover"), resp.hovered(), 0.12);
    let painter = ui.painter();
    let fill = if active {
        with_alpha(BLUE, (150.0 + 50.0 * hover_t) as u8)
    } else {
        Color32::from_white_alpha((12.0 + 14.0 * hover_t) as u8)
    };
    painter.rect_filled(rect, CornerRadius::same(13), fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(13),
        Stroke::new(
            1.0_f32,
            if active {
                with_alpha(BLUE, 200)
            } else {
                HAIRLINE
            },
        ),
        StrokeKind::Inside,
    );
    let text_col = if active {
        Color32::WHITE
    } else {
        mix(TXT_2, TXT_1, hover_t)
    };
    painter.galley(rect.center() - galley.size() * 0.5, galley, text_col);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn badge(ui: &mut egui::Ui, text: &str, tint: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font_medium(10.5), tint);
    let size = galley.size() + Vec2::new(16.0, 7.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        CornerRadius::same((size.y * 0.5) as u8),
        with_alpha(tint, 30),
    );
    painter.galley(rect.center() - galley.size() * 0.5, galley, tint);
}

fn section_label(ui: &mut egui::Ui, text: &str) {
    ui.label(rich(text, font_medium(10.0), TXT_3));
}

fn micro_tile(ui: &mut egui::Ui, title: &str, value: &str, val_color: Color32) {
    egui::Frame::NONE
        .fill(Color32::from_white_alpha(8))
        .corner_radius(CornerRadius::same(10))
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(rich(title, font_regular(10.0), TXT_3));
            ui.label(rich(value, font_semibold(12.0), val_color));
        });
}

fn callout(ui: &mut egui::Ui, text: &str, tint: Color32) {
    egui::Frame::NONE
        .fill(with_alpha(tint, 20))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(10, 7))
        .stroke(Stroke::new(1.0_f32, with_alpha(tint, 64)))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(rich(text, font_regular(11.0), tint));
        });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuiRenderer {
    Wgpu,
    Glow,
}

pub fn launch_gui(runner: EmulatorRunner, renderer: GuiRenderer) -> Result<(), String> {
    let eframe_renderer = match renderer {
        GuiRenderer::Wgpu => eframe::Renderer::Wgpu,
        GuiRenderer::Glow => eframe::Renderer::Glow,
    };

    println!(
        "[GUI] Starting window with {:?} renderer (4x MSAA)...",
        renderer
    );

    let mut wgpu_options = eframe::egui_wgpu::WgpuConfiguration::default();
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(ref mut setup) = wgpu_options.wgpu_setup {
        // Prefer DirectX 12 on Windows, falling back to Vulkan if needed
        setup.instance_descriptor.backends = wgpu::Backends::DX12 | wgpu::Backends::VULKAN;
        setup.power_preference = wgpu::PowerPreference::HighPerformance;
    }

    let options = eframe::NativeOptions {
        renderer: eframe_renderer,
        wgpu_options,
        multisampling: 4,
        viewport: egui::ViewportBuilder::default()
            .with_title("Waveshare ESP32-S3 AMOLED 1.75C")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 620.0]),
        ..Default::default()
    };

    let res = eframe::run_native(
        "Waveshare ESP32-S3 AMOLED 1.75C",
        options,
        Box::new(move |cc| {
            println!("[GUI] Renderer context initialized cleanly.");
            theme::configure_modern_style(&cc.egui_ctx);
            Ok(Box::new(EmulatorApp::new(runner)))
        }),
    )
    .map_err(|e| format!("GUI error ({renderer:?}): {e}"));

    println!("[GUI] Event loop exited.");
    res
}
