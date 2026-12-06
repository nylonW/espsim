//! Full-bleed minimalist multi-device desktop GUI for the Waveshare ESP32-S3-Touch-AMOLED-1.75C simulator (`espsim`).
//!
//! Layout:
//! - Full-bleed animated ambient mesh-gradient canvas
//! - Left floating glass Devices sidebar (add, rename, power on/off, duplicate, delete, load .wasm, right-click context menu)
//! - Dead-center circular 1.75C AMOLED watch hero with a tiny scene pill above it
//! - Top-right floating glass inspector card (collapsible to a compact KPI pill)
//! - Bottom-center floating glass icon dock with quick actions
//! - Drag & Drop `.wasm` anywhere onto the window + optional Auto-Reload on rebuild
//! - True 1:1 wall-clock pacing so CPU/QSPI/PSRAM overload visibly stutters like real hardware

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Id, LayerId, Margin, Order, Pos2,
    Rect, Sense, Stroke, StrokeKind, Vec2,
};
use esp32s3_soc::SocConfig;
use waveshare_175c_hal::hw::{FRAME_PERIOD_US, INTERNAL_SRAM_BYTES, PSRAM_BYTES};
use waveshare_175c_hal::types::{BleState, WifiState};
use waveshare_175c_hal::BoardHal;

use crate::runner::EmulatorRunner;
use crate::ui::file_dialog;
use crate::ui::graphics::{self, Icon};
use crate::ui::imu_3d::draw_imu_3d_rig;
use crate::ui::theme;
use crate::ui::watch_stage::WatchSurfaceRenderer;

// ── Layout metrics ──
const EDGE_MARGIN: f32 = 20.0;
const SIDEBAR_WIDTH: f32 = 236.0;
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

fn file_mtime(path: Option<&Path>) -> Option<SystemTime> {
    path.and_then(|p| std::fs::metadata(p).ok()?.modified().ok())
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

/// An independent emulated Waveshare ESP32-S3-Touch-AMOLED-1.75C instance.
struct DeviceInstance {
    id: u64,
    name: String,
    runner: EmulatorRunner,
    powered_on: bool,
    paused: bool,
    realtime_pacing: bool,
    auto_reload: bool,
    last_file_mtime: Option<SystemTime>,
    last_mtime_check: Instant,
    last_wall_tick: Instant,
    virtual_budget_us: f64,
    frame_samples: Vec<f32>,
    bottlenecks: Vec<String>,
    bottlenecks_at: Option<Instant>,
}

impl DeviceInstance {
    fn new(id: u64, name: String, mut runner: EmulatorRunner) -> Self {
        let _ = runner.step_frame();
        let mtime = file_mtime(runner.wasm_path());
        Self {
            id,
            name,
            runner,
            powered_on: true,
            paused: false,
            realtime_pacing: true,
            auto_reload: true,
            last_file_mtime: mtime,
            last_mtime_check: Instant::now(),
            last_wall_tick: Instant::now(),
            virtual_budget_us: 0.0,
            frame_samples: Vec::with_capacity(SAMPLE_WINDOW),
            bottlenecks: Vec::new(),
            bottlenecks_at: None,
        }
    }

    fn wake_frame_budget(&mut self) {
        if self.virtual_budget_us < 1.0 {
            self.virtual_budget_us = 1.0;
        }
    }

    /// Advance this device in 1:1 wall-clock lockstep (returns optional error toast).
    fn step_realtime(&mut self, is_active: bool) -> Option<String> {
        let now = Instant::now();
        let wall_dt_us = now
            .duration_since(self.last_wall_tick)
            .as_secs_f64()
            .min(0.1)
            * 1_000_000.0;
        self.last_wall_tick = now;

        if !self.powered_on || self.paused {
            return None;
        }

        if !self.realtime_pacing {
            if let Err(e) = self.runner.step_frame() {
                self.paused = true;
                return Some(format!("{}: {e}", self.name));
            }
            return None;
        }

        self.virtual_budget_us = (self.virtual_budget_us + wall_dt_us).min(80_000.0);
        // Active device can step up to 3 catch-up frames; background devices step at most 1 per paint
        let max_steps = if is_active { 3 } else { 1 };
        let mut steps = 0;
        while self.virtual_budget_us > 0.0 && steps < max_steps {
            match self.runner.step_frame() {
                Ok(m) => {
                    self.virtual_budget_us -= m.frame_time_ms * 1000.0;
                    if self.virtual_budget_us < -350_000.0 {
                        self.virtual_budget_us = -350_000.0;
                    }
                    steps += 1;
                }
                Err(e) => {
                    self.paused = true;
                    return Some(format!("{}: {e}", self.name));
                }
            }
        }
        None
    }

    fn check_auto_reload(&mut self) -> Option<Result<String, String>> {
        if !self.auto_reload || !self.powered_on {
            return None;
        }
        if self.last_mtime_check.elapsed().as_secs_f32() < 0.6 {
            return None;
        }
        self.last_mtime_check = Instant::now();
        let path = self.runner.wasm_path()?;
        let cur_mtime = file_mtime(Some(path))?;
        if self.last_file_mtime.is_some_and(|prev| cur_mtime > prev) {
            self.last_file_mtime = Some(cur_mtime);
            match self.runner.reload() {
                Ok(()) => {
                    let _ = self.runner.step_frame();
                    return Some(Ok(format!("Hot-reloaded {}", self.name)));
                }
                Err(e) => return Some(Err(format!("Hot-reload failed: {e}"))),
            }
        }
        None
    }

    fn refresh_telemetry(&mut self) {
        let hist = &self.runner.board().history;
        let skip = hist.len().saturating_sub(SAMPLE_WINDOW);
        self.frame_samples.clear();
        self.frame_samples
            .extend(hist.iter().skip(skip).map(|m| m.frame_time_ms as f32));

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
        if !self.powered_on {
            return (0.0, 0.0);
        }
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

    fn status_color(&self) -> Color32 {
        if !self.powered_on {
            TXT_3
        } else if self.paused {
            AMBER
        } else {
            let (fps, _) = self.rolling_fps_and_ms();
            fps_color(fps)
        }
    }

    fn load_wasm(&mut self, path: &Path) -> Result<(), String> {
        let cfg = self.runner.board().config.clone();
        let qspi = self.runner.board().display.qspi_clock_mhz;
        let mut next_cfg = cfg;
        next_cfg.qspi_clock_mhz = qspi;
        let new_runner = EmulatorRunner::new_wasm(path, next_cfg)?;
        self.runner = new_runner;
        self.powered_on = true;
        self.paused = false;
        self.last_file_mtime = file_mtime(Some(path));
        self.last_wall_tick = Instant::now();
        self.virtual_budget_us = 0.0;
        self.frame_samples.clear();
        self.bottlenecks.clear();
        self.bottlenecks_at = None;
        let _ = self.runner.step_frame();
        Ok(())
    }
}

/// Deferred sidebar actions triggered inside the right-click context menu or row buttons.
enum SidebarAction {
    Select(usize),
    AddNew,
    TogglePower(usize),
    TogglePause(usize),
    LoadWasm(usize),
    Reload(usize),
    ToggleAutoReload(usize),
    StartRename(usize),
    Duplicate(usize),
    Delete(usize),
}

pub struct EmulatorApp {
    devices: Vec<DeviceInstance>,
    active_idx: usize,
    next_device_id: u64,
    watch: WatchSurfaceRenderer,
    started_at: Instant,

    // Sidebar & rename UI state
    sidebar_expanded: bool,
    renaming_id: Option<u64>,
    rename_buf: String,
    rename_needs_focus: bool,

    // Right inspector & display UI state
    inspector_expanded: bool,
    active_tab: InspectorTab,
    circular_mask: bool,
    show_tear_overlay: bool,
    ble_input_text: String,
    toast_text: String,
    toast_at: Option<Instant>,
}

impl EmulatorApp {
    pub fn new(runner: EmulatorRunner) -> Self {
        let initial_name = match runner.wasm_path() {
            Some(p) => p
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "Watch 1".to_string()),
            None => "Watch 1".to_string(),
        };
        let first = DeviceInstance::new(1, initial_name, runner);
        Self {
            devices: vec![first],
            active_idx: 0,
            next_device_id: 2,
            watch: WatchSurfaceRenderer::new(),
            started_at: Instant::now(),
            sidebar_expanded: true,
            renaming_id: None,
            rename_buf: String::new(),
            rename_needs_focus: false,
            inspector_expanded: true,
            active_tab: InspectorTab::Perf,
            circular_mask: true,
            show_tear_overlay: true,
            ble_input_text: "Hello from iPhone".to_string(),
            toast_text: String::new(),
            toast_at: None,
        }
    }

    fn active(&self) -> &DeviceInstance {
        &self.devices[self.active_idx]
    }

    fn active_mut(&mut self) -> &mut DeviceInstance {
        &mut self.devices[self.active_idx]
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.toast_text = text.into();
        self.toast_at = Some(Instant::now());
    }

    fn select_device(&mut self, idx: usize) {
        if idx < self.devices.len() && idx != self.active_idx {
            self.active_idx = idx;
            self.watch.invalidate_texture();
            self.active_mut().refresh_telemetry();
        }
    }

    fn spawn_device_from_template(
        &mut self,
        template_idx: Option<usize>,
        custom_name: Option<String>,
    ) {
        let id = self.next_device_id;
        self.next_device_id += 1;

        let (wasm_path, cfg) = if let Some(idx) = template_idx.and_then(|i| self.devices.get(i)) {
            let mut c = idx.runner.board().config.clone();
            c.qspi_clock_mhz = idx.runner.board().display.qspi_clock_mhz;
            (idx.runner.wasm_path().map(Path::to_path_buf), c)
        } else {
            let c = SocConfig::default();
            let p = self.active().runner.wasm_path().map(Path::to_path_buf);
            (p, c)
        };

        let runner = match wasm_path {
            Some(ref p) => match EmulatorRunner::new_wasm(p, cfg.clone()) {
                Ok(r) => r,
                Err(_) => EmulatorRunner::new_native(cfg),
            },
            None => EmulatorRunner::new_native(cfg),
        };

        let name = custom_name.unwrap_or_else(|| format!("Watch {id}"));
        let dev = DeviceInstance::new(id, name.clone(), runner);
        self.devices.push(dev);
        self.active_idx = self.devices.len() - 1;
        self.watch.invalidate_texture();
        self.toast(format!("Added {name}"));
    }

    fn load_wasm_into(&mut self, idx: usize, path: PathBuf) {
        if let Some(dev) = self.devices.get_mut(idx) {
            let fname = path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "guest.wasm".to_string());
            match dev.load_wasm(&path) {
                Ok(()) => {
                    let dev_name = dev.name.clone();
                    if idx == self.active_idx {
                        self.watch.invalidate_texture();
                    }
                    self.toast(format!("Loaded {fname} -> {dev_name}"));
                }
                Err(e) => self.toast(format!("Load failed: {e}")),
            }
        }
    }

    fn pick_and_load_wasm(&mut self, idx: usize) {
        if let Some(path) = file_dialog::pick_wasm_file() {
            self.load_wasm_into(idx, path);
        }
    }

    fn apply_sidebar_action(&mut self, action: SidebarAction) {
        match action {
            SidebarAction::Select(idx) => self.select_device(idx),
            SidebarAction::AddNew => self.spawn_device_from_template(None, None),
            SidebarAction::TogglePower(idx) => {
                if let Some(dev) = self.devices.get_mut(idx) {
                    dev.powered_on = !dev.powered_on;
                    dev.last_wall_tick = Instant::now();
                    if dev.powered_on {
                        dev.wake_frame_budget();
                    }
                    let msg = format!(
                        "{}: {}",
                        dev.name,
                        if dev.powered_on {
                            "powered on"
                        } else {
                            "powered off"
                        }
                    );
                    if idx == self.active_idx {
                        self.watch.invalidate_texture();
                    }
                    self.toast(msg);
                }
            }
            SidebarAction::TogglePause(idx) => {
                if let Some(dev) = self.devices.get_mut(idx) {
                    dev.paused = !dev.paused;
                    dev.last_wall_tick = Instant::now();
                    let msg = format!(
                        "{}: {}",
                        dev.name,
                        if dev.paused { "paused" } else { "running" }
                    );
                    self.toast(msg);
                }
            }
            SidebarAction::LoadWasm(idx) => self.pick_and_load_wasm(idx),
            SidebarAction::Reload(idx) => {
                if let Some(dev) = self.devices.get_mut(idx) {
                    match dev.runner.reload() {
                        Ok(()) => {
                            let _ = dev.runner.step_frame();
                            dev.last_file_mtime = file_mtime(dev.runner.wasm_path());
                            let name = dev.name.clone();
                            if idx == self.active_idx {
                                self.watch.invalidate_texture();
                            }
                            self.toast(format!("Reloaded {name}"));
                        }
                        Err(e) => self.toast(format!("Reload failed: {e}")),
                    }
                }
            }
            SidebarAction::ToggleAutoReload(idx) => {
                if let Some(dev) = self.devices.get_mut(idx) {
                    dev.auto_reload = !dev.auto_reload;
                    let msg = format!(
                        "{}: auto-reload {}",
                        dev.name,
                        if dev.auto_reload { "on" } else { "off" }
                    );
                    self.toast(msg);
                }
            }
            SidebarAction::StartRename(idx) => {
                if let Some(dev) = self.devices.get(idx) {
                    self.renaming_id = Some(dev.id);
                    self.rename_buf = dev.name.clone();
                    self.rename_needs_focus = true;
                }
            }
            SidebarAction::Duplicate(idx) => {
                let copy_name = self.devices.get(idx).map(|d| format!("{} copy", d.name));
                self.spawn_device_from_template(Some(idx), copy_name);
            }
            SidebarAction::Delete(idx) => {
                if self.devices.len() > 1 && idx < self.devices.len() {
                    let removed = self.devices.remove(idx);
                    if self.renaming_id == Some(removed.id) {
                        self.renaming_id = None;
                    }
                    if self.active_idx >= self.devices.len() {
                        self.active_idx = self.devices.len() - 1;
                    } else if idx < self.active_idx {
                        self.active_idx -= 1;
                    }
                    self.watch.invalidate_texture();
                    self.toast(format!("Removed {}", removed.name));
                }
            }
        }
    }

    // ── Actions shared by the dock, the inspector and keyboard shortcuts ──

    fn toggle_pause(&mut self) {
        let dev = self.active_mut();
        dev.paused = !dev.paused;
        dev.last_wall_tick = Instant::now();
    }

    fn step_single(&mut self) {
        let dev = self.active_mut();
        if !dev.powered_on {
            return;
        }
        dev.paused = true;
        if let Err(e) = dev.runner.step_frame() {
            self.toast(format!("Error: {e}"));
        }
    }

    fn next_scene(&mut self) {
        let dev = self.active_mut();
        if !dev.powered_on {
            return;
        }
        dev.runner.board_mut().buttons.boot_just_pressed = true;
        dev.wake_frame_budget();
    }

    fn set_wifi(&mut self, on: bool) {
        let dev = self.active_mut();
        dev.runner.board_mut().wifi_set_enabled(on);
        if on {
            dev.runner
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
        let dev = self.active_mut();
        dev.runner.board_mut().ble_set_enabled(on);
        if on {
            dev.runner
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
        self.active_mut().runner.board_mut().display.qspi_clock_mhz = mhz;
        self.toast(format!("CO5300 QSPI @ {mhz} MHz"));
    }

    fn reload_os(&mut self) {
        let idx = self.active_idx;
        self.apply_sidebar_action(SidebarAction::Reload(idx));
    }

    fn snapshot(&mut self) {
        let dev = self.active();
        let safe_name: String = dev
            .name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let path = PathBuf::from(format!(
            "out/snapshot_{}_d{}_f{}.png",
            safe_name,
            dev.id,
            dev.runner.board().frame_index
        ));
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let res = dev
            .runner
            .board()
            .display
            .save_png(&path, self.circular_mask);
        match res {
            Ok(()) => self.toast(format!("Saved {}", path.display())),
            Err(e) => self.toast(format!("PNG error: {e}")),
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        for path in dropped {
            if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("wasm"))
            {
                let idx = self.active_idx;
                self.load_wasm_into(idx, path);
                break;
            } else {
                self.toast("Drop a compiled .wasm guest OS file");
            }
        }
    }

    // ── Canvas: background, watch hero, scene pill, toast, drag-drop overlay ──

    fn draw_canvas(&mut self, ui: &mut egui::Ui, fps: f64) {
        let full = ui.max_rect();
        let ctx = ui.ctx().clone();
        let powered = self.active().powered_on;
        let health = if powered {
            (fps / 60.0).clamp(0.0, 1.0) as f32
        } else {
            0.5
        };
        graphics::draw_ambient_mesh_bg(
            ui.painter(),
            full,
            self.started_at.elapsed().as_secs_f64(),
            health,
        );

        // Compute centered hero watch diameter with symmetric breathing room around both floating cards
        let left_t = ctx.animate_bool_with_time(
            Id::new("sidebar_expanded_anim"),
            self.sidebar_expanded,
            0.25,
        );
        let right_t = ctx.animate_bool_with_time(
            Id::new("inspector_expanded_anim"),
            self.inspector_expanded,
            0.25,
        );
        let left_reserve = egui::lerp(110.0..=SIDEBAR_WIDTH + EDGE_MARGIN * 1.5, left_t);
        let right_reserve = egui::lerp(130.0..=CARD_WIDTH + EDGE_MARGIN * 1.5, right_t);
        let max_side = left_reserve.max(right_reserve);

        let vert_room = full.height() - 2.0 * 104.0;
        let horiz_room = full.width() - 2.0 * max_side;
        let diameter = (vert_room.min(horiz_room) / 1.18).clamp(220.0, 424.0);
        // Shift center gently into available horizontal corridor between left & right cards
        let center_x =
            full.left() + left_reserve + (full.width() - left_reserve - right_reserve) * 0.5;
        let center = Pos2::new(center_x, full.center().y);

        // Tiny pill above the watch showing active device name + OS scene
        let dev_name = self.active().name.clone();
        let scene_label = self.active().runner.board().debug_label.clone();
        let pill_text = if !powered {
            format!("{dev_name} · Powered Off")
        } else if scene_label.is_empty() {
            dev_name
        } else {
            format!("{dev_name} · {scene_label}")
        };
        {
            let galley = ui
                .painter()
                .layout_no_wrap(pill_text, font_medium(11.5), TXT_2);
            let size = galley.size() + Vec2::new(24.0, 10.0);
            let pill_center =
                Pos2::new(center.x, center.y - diameter * 0.5 - diameter * 0.08 - 30.0);
            let rect = Rect::from_center_size(pill_center, size);
            graphics::draw_glass_surface(ui.painter(), rect, size.y * 0.5, 120);
            ui.painter()
                .galley(rect.center() - galley.size() * 0.5, galley, TXT_2);
        }

        let circular = self.circular_mask;
        let active_idx = self.active_idx;
        let interaction = self.watch.draw_watch_hero(
            ui,
            &mut self.devices[active_idx].runner,
            center,
            diameter,
            circular,
        );
        if interaction.woke || interaction.boot_clicked || interaction.pwr_clicked {
            if !powered && interaction.pwr_clicked {
                self.apply_sidebar_action(SidebarAction::TogglePower(active_idx));
            } else {
                self.devices[active_idx].wake_frame_budget();
            }
        }

        // Sleek obsidian powered-off overlay over the circular screen when device is turned off
        if !powered {
            let screen_r = diameter * 0.5;
            ui.painter()
                .circle_filled(center, screen_r + 1.0, Color32::from_rgb(6, 7, 10));
            ui.painter().circle_stroke(
                center,
                screen_r,
                Stroke::new(1.0_f32, Color32::from_white_alpha(18)),
            );
            graphics::draw_icon(
                ui.painter(),
                center - Vec2::new(0.0, 14.0),
                26.0,
                Icon::Power,
                TXT_3,
            );
            ui.painter().text(
                center + Vec2::new(0.0, 18.0),
                Align2::CENTER_CENTER,
                "Powered Off",
                font_medium(13.0),
                TXT_2,
            );
            ui.painter().text(
                center + Vec2::new(0.0, 36.0),
                Align2::CENTER_CENTER,
                "Click PWR or right-click in Devices to boot",
                font_regular(11.0),
                TXT_3,
            );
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
                let rect = Rect::from_center_size(Pos2::new(full.center().x, y), size);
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

        // Gorgeous drag-and-drop overlay when dragging a `.wasm` file over the window
        let hovering_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if hovering_files {
            let overlay = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("wasm_drop_ov")));
            overlay.rect_filled(full, 0.0, Color32::from_rgba_unmultiplied(6, 8, 14, 185));
            let drop_box = Rect::from_center_size(full.center(), Vec2::new(340.0, 132.0));
            graphics::draw_glass_surface(&overlay, drop_box, 22.0, 220);
            overlay.rect_stroke(
                drop_box.shrink(2.0),
                CornerRadius::same(20),
                Stroke::new(1.5_f32, with_alpha(BLUE, 190)),
                StrokeKind::Inside,
            );
            graphics::draw_icon(
                &overlay,
                drop_box.center() - Vec2::new(0.0, 20.0),
                26.0,
                Icon::FolderOpen,
                CYAN,
            );
            overlay.text(
                drop_box.center() + Vec2::new(0.0, 14.0),
                Align2::CENTER_CENTER,
                format!("Drop .wasm into \"{}\"", self.active().name),
                font_semibold(14.0),
                TXT_1,
            );
            overlay.text(
                drop_box.center() + Vec2::new(0.0, 34.0),
                Align2::CENTER_CENTER,
                "Instant flash & boot on ESP32-S3 VM",
                font_regular(11.5),
                TXT_2,
            );
        }
    }

    // ── Left floating glass Devices sidebar (multi-instance manager + context menu) ──

    fn draw_devices_sidebar(&mut self, ctx: &egui::Context) {
        let running_count = self.devices.iter().filter(|d| d.powered_on).count();
        let total_count = self.devices.len();

        if !self.sidebar_expanded {
            let area = egui::Area::new(Id::new("devices_collapsed_pill"))
                .anchor(Align2::LEFT_TOP, Vec2::new(EDGE_MARGIN, EDGE_MARGIN))
                .order(Order::Foreground);
            let res = area.show(ctx, |ui| {
                egui::Frame::NONE
                    .inner_margin(Margin::symmetric(14, 9))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            let (ico, _) =
                                ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            graphics::draw_icon(
                                ui.painter(),
                                ico.center(),
                                15.0,
                                Icon::Layers,
                                BLUE,
                            );
                            ui.label(rich(
                                format!("Devices · {running_count}/{total_count}"),
                                font_medium(12.5),
                                TXT_1,
                            ));
                            let (chev, _) =
                                ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                            graphics::draw_icon(
                                ui.painter(),
                                chev.center(),
                                12.0,
                                Icon::ChevronDown,
                                TXT_2,
                            );
                        });
                    });
                ui.interact(ui.min_rect(), Id::new("devices_pill_click"), Sense::click())
            });
            let rect = res.response.rect;
            let hover_t = ctx.animate_bool_with_time(
                Id::new("devices_pill_hover"),
                res.inner.hovered(),
                0.14,
            );
            paint_glass_behind(
                ctx,
                "devices_pill_glass",
                rect,
                rect.height() * 0.5,
                185 + (35.0 * hover_t) as u8,
            );
            if res
                .inner
                .on_hover_text("Show devices sidebar")
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                self.sidebar_expanded = true;
            }
            return;
        }

        let mut pending: Option<SidebarAction> = None;
        let screen = ctx.screen_rect();
        let max_h = (screen.height() - EDGE_MARGIN - 110.0).clamp(240.0, 520.0);

        let area = egui::Area::new(Id::new("devices_sidebar"))
            .anchor(Align2::LEFT_TOP, Vec2::new(EDGE_MARGIN, EDGE_MARGIN))
            .order(Order::Foreground);

        let res = area.show(ctx, |ui| {
            egui::Frame::NONE
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    let inner_w = SIDEBAR_WIDTH - 28.0;
                    ui.set_width(inner_w);
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);

                    // Sidebar header: ESP32-S3 Devices + Add (+) + Collapse
                    ui.horizontal(|ui| {
                        ui.label(rich("DEVICES", font_semibold(11.0), TXT_2));
                        badge(ui, &format!("{running_count}/{total_count}"), BLUE);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(ui, "collapse_devices", Icon::ChevronUp, 24.0, TXT_2)
                                .on_hover_text("Collapse sidebar")
                                .clicked()
                            {
                                self.sidebar_expanded = false;
                            }
                            if icon_button(ui, "add_device_btn", Icon::Plus, 24.0, BLUE)
                                .on_hover_text("Add new ESP32-S3 watch instance")
                                .clicked()
                            {
                                pending = Some(SidebarAction::AddNew);
                            }
                        });
                    });

                    ui.add_space(2.0);

                    // Scrollable device rows with right-click context menu!
                    let scroll_max = (max_h - 112.0).max(110.0);
                    egui::ScrollArea::vertical()
                        .id_salt("devices_list_scroll")
                        .max_height(scroll_max)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_width(inner_w);
                            ui.spacing_mut().item_spacing.y = 5.0;

                            let device_count = self.devices.len();
                            for idx in 0..device_count {
                                let dev_id = self.devices[idx].id;
                                let is_selected = idx == self.active_idx;
                                let is_renaming = self.renaming_id == Some(dev_id);

                                if is_renaming {
                                    // Clean inline rename editor
                                    let edit_id = Id::new(("rename_device", dev_id));
                                    let te = egui::TextEdit::singleline(&mut self.rename_buf)
                                        .id(edit_id)
                                        .desired_width(inner_w - 8.0)
                                        .font(font_medium(12.5));
                                    let resp = ui.add(te);
                                    if self.rename_needs_focus {
                                        resp.request_focus();
                                        self.rename_needs_focus = false;
                                    }
                                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                                    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                    if enter || resp.lost_focus() {
                                        let trimmed = self.rename_buf.trim();
                                        if !trimmed.is_empty() {
                                            self.devices[idx].name = trimmed.to_string();
                                        }
                                        self.renaming_id = None;
                                    } else if esc {
                                        self.renaming_id = None;
                                    }
                                    continue;
                                }

                                let name = self.devices[idx].name.clone();
                                let powered = self.devices[idx].powered_on;
                                let paused = self.devices[idx].paused;
                                let auto_rel = self.devices[idx].auto_reload;
                                let status_col = self.devices[idx].status_color();
                                let (dfps, _) = self.devices[idx].rolling_fps_and_ms();
                                let fw = self.devices[idx].runner.display_firmware_name();
                                let mhz = self.devices[idx].runner.board().display.qspi_clock_mhz;
                                let sub = if !powered {
                                    format!("Off · {mhz} MHz")
                                } else if paused {
                                    format!("Paused · {fw}")
                                } else {
                                    format!("{dfps:.0} fps · {fw}")
                                };

                                let row_h = 46.0_f32;
                                let (rect, resp) = ui
                                    .allocate_exact_size(Vec2::new(inner_w, row_h), Sense::click());
                                let hover_t = ui.ctx().animate_bool_with_time(
                                    Id::new(("dev_row_hover", dev_id)),
                                    resp.hovered(),
                                    0.12,
                                );

                                // Quick inline power toggle hitbox on right side of row
                                let pwr_rect = Rect::from_center_size(
                                    Pos2::new(rect.right() - 18.0, rect.center().y),
                                    Vec2::splat(24.0),
                                );
                                let pwr_resp = ui.interact(
                                    pwr_rect,
                                    Id::new(("dev_row_pwr", dev_id)),
                                    Sense::click(),
                                );

                                let painter = ui.painter();
                                let bg = if is_selected {
                                    with_alpha(BLUE, 34)
                                } else if hover_t > 0.001 {
                                    Color32::from_white_alpha((14.0 * hover_t) as u8)
                                } else {
                                    Color32::from_white_alpha(6)
                                };
                                painter.rect_filled(rect, CornerRadius::same(12), bg);
                                painter.rect_stroke(
                                    rect,
                                    CornerRadius::same(12),
                                    Stroke::new(
                                        1.0_f32,
                                        if is_selected {
                                            with_alpha(BLUE, 130)
                                        } else {
                                            HAIRLINE
                                        },
                                    ),
                                    StrokeKind::Inside,
                                );

                                // Live status indicator dot
                                let dot = Pos2::new(rect.left() + 14.0, rect.center().y);
                                if powered {
                                    painter.circle_filled(dot, 6.0, with_alpha(status_col, 38));
                                }
                                painter.circle_filled(dot, 3.4, status_col);

                                // Device title & clipped firmware/FPS subtitle
                                let text_left = rect.left() + 28.0;
                                painter.text(
                                    Pos2::new(text_left, rect.center().y - 7.5),
                                    Align2::LEFT_CENTER,
                                    truncate_chars(&name, 17),
                                    font_medium(12.5),
                                    if powered { TXT_1 } else { TXT_2 },
                                );
                                painter.text(
                                    Pos2::new(text_left, rect.center().y + 8.5),
                                    Align2::LEFT_CENTER,
                                    truncate_chars(&sub, 22),
                                    font_regular(10.5),
                                    TXT_3,
                                );

                                // Power button icon
                                let pwr_col = if pwr_resp.hovered() {
                                    if powered {
                                        CORAL
                                    } else {
                                        MINT
                                    }
                                } else if powered {
                                    with_alpha(MINT, 190)
                                } else {
                                    TXT_3
                                };
                                if pwr_resp.hovered() {
                                    painter.circle_filled(
                                        pwr_rect.center(),
                                        11.0,
                                        Color32::from_white_alpha(16),
                                    );
                                }
                                graphics::draw_icon(
                                    painter,
                                    pwr_rect.center(),
                                    12.5,
                                    Icon::Power,
                                    pwr_col,
                                );

                                if pwr_resp
                                    .on_hover_text(if powered { "Power Off" } else { "Power On" })
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked()
                                {
                                    pending = Some(SidebarAction::TogglePower(idx));
                                } else if resp.double_clicked() {
                                    pending = Some(SidebarAction::StartRename(idx));
                                } else if resp.clicked() {
                                    pending = Some(SidebarAction::Select(idx));
                                }

                                // Right-click context menu!
                                resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .context_menu(|ui| {
                                        ui.set_min_width(168.0);
                                        if ui
                                            .button(if powered { "Power Off" } else { "Power On" })
                                            .clicked()
                                        {
                                            pending = Some(SidebarAction::TogglePower(idx));
                                            ui.close_menu();
                                        }
                                        if powered
                                            && ui
                                                .button(if paused { "Resume" } else { "Pause" })
                                                .clicked()
                                        {
                                            pending = Some(SidebarAction::TogglePause(idx));
                                            ui.close_menu();
                                        }
                                        ui.separator();
                                        if ui.button("Load .wasm...").clicked() {
                                            pending = Some(SidebarAction::LoadWasm(idx));
                                            ui.close_menu();
                                        }
                                        if ui.button("Reload Firmware").clicked() {
                                            pending = Some(SidebarAction::Reload(idx));
                                            ui.close_menu();
                                        }
                                        if ui
                                            .button(if auto_rel {
                                                "Auto-Reload: ON"
                                            } else {
                                                "Auto-Reload: OFF"
                                            })
                                            .clicked()
                                        {
                                            pending = Some(SidebarAction::ToggleAutoReload(idx));
                                            ui.close_menu();
                                        }
                                        ui.separator();
                                        if ui.button("Rename...").clicked() {
                                            pending = Some(SidebarAction::StartRename(idx));
                                            ui.close_menu();
                                        }
                                        if ui.button("Duplicate").clicked() {
                                            pending = Some(SidebarAction::Duplicate(idx));
                                            ui.close_menu();
                                        }
                                        ui.add_enabled_ui(device_count > 1, |ui| {
                                            if ui
                                                .button(rich(
                                                    "Delete",
                                                    font_medium(12.0),
                                                    if device_count > 1 { CORAL } else { TXT_3 },
                                                ))
                                                .clicked()
                                            {
                                                pending = Some(SidebarAction::Delete(idx));
                                                ui.close_menu();
                                            }
                                        });
                                    });
                            }
                        });

                    ui.add_space(4.0);
                    // Footer quick load + subtle drag-drop hint
                    ui.horizontal(|ui| {
                        if chip(ui, "Load .wasm...", false).clicked() {
                            pending = Some(SidebarAction::LoadWasm(self.active_idx));
                        }
                        if chip(ui, "+ Add", true).clicked() {
                            pending = Some(SidebarAction::AddNew);
                        }
                    });
                    ui.label(rich(
                        "Right-click device · Drop .wasm",
                        font_regular(10.0),
                        TXT_3,
                    ));
                });
        });

        paint_glass_behind(
            ctx,
            "devices_sidebar_glass",
            res.response.rect,
            CARD_RADIUS,
            theme::GLASS_ALPHA,
        );

        if let Some(action) = pending {
            self.apply_sidebar_action(action);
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
                            let col = self.active().status_color();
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
        let tears = self.active().last_tears();
        let powered = self.active().powered_on;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(rich(
                if powered {
                    format!("{fps:.1}")
                } else {
                    "OFF".to_string()
                },
                font_semibold(30.0),
                self.active().status_color(),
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
            &self.active().frame_samples,
            FRAME_BUDGET_MS,
        );
    }

    fn draw_tab_perf(&mut self, ui: &mut egui::Ui) {
        if let Some(m) = self.active().runner.board().history.back().cloned() {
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
                let mhz = self.active().runner.board().display.qspi_clock_mhz;
                let cur = if mhz >= 80 { 0 } else { 1 };
                ui.allocate_ui(Vec2::new(132.0, 24.0), |ui| {
                    let picked = segmented(ui, "qspi_seg", &["80 MHz", "40 MHz"], cur, 24.0);
                    if picked != cur {
                        self.set_qspi(if picked == 0 { 80 } else { 40 });
                    }
                });
            });
        });
        let mut dual = self.active().runner.board().config.dual_core_enabled;
        if toggle_row(
            ui,
            "dual_core",
            &mut dual,
            "Dual-Core LX7",
            "Parallel strip rendering",
        ) {
            self.active_mut()
                .runner
                .board_mut()
                .config
                .dual_core_enabled = dual;
        }
        let mut rt = self.active().realtime_pacing;
        if toggle_row(
            ui,
            "realtime",
            &mut rt,
            "1:1 Real-Time",
            "Wall-clock paced like real hardware",
        ) {
            self.active_mut().realtime_pacing = rt;
        }
        let mut ar = self.active().auto_reload;
        if toggle_row(
            ui,
            "auto_reload",
            &mut ar,
            "Auto-Reload .wasm",
            "Hot-flash when rebuilt on disk",
        ) {
            self.active_mut().auto_reload = ar;
        }

        let f64_cycles = self
            .active()
            .runner
            .board()
            .history
            .back()
            .map(|m| m.cycles.f64_softfloat_cycles)
            .unwrap_or(0);
        let bottlenecks = self.active().bottlenecks.clone();
        if f64_cycles > 50_000 || !bottlenecks.is_empty() {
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
            for b in bottlenecks.iter().take(3) {
                callout(ui, b, AMBER);
            }
        }
    }

    fn draw_tab_3d(&mut self, ui: &mut egui::Ui) {
        draw_imu_3d_rig(ui, &mut self.active_mut().runner.board_mut().imu, 190.0);
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if chip(ui, "Wrist", false).clicked() {
                self.active_mut()
                    .runner
                    .board_mut()
                    .imu
                    .trigger_wrist_raise();
            }
            if chip(ui, "Shake", false).clicked() {
                self.active_mut().runner.board_mut().imu.trigger_shake();
            }
            let spin = self.active().runner.board().imu.auto_spin;
            if chip(ui, "Spin", spin).clicked() {
                self.active_mut().runner.board_mut().imu.auto_spin = !spin;
            }
            if chip(ui, "Flat", false).clicked() {
                self.active_mut().runner.board_mut().imu.reset_flat();
            }
        });
        ui.add_space(6.0);
        section_label(ui, "ORIENTATION");
        let imu = &mut self.active_mut().runner.board_mut().imu;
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
        let mut wifi_en = self.active().runner.board().radio.wifi_enabled;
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
            let ws = self.active().runner.board().radio.wifi_status;
            ui.label(rich(
                format!(
                    "{:?} · {} dBm · {}.{}.{}.{}",
                    ws.state, ws.rssi_dbm, ws.ip[0], ws.ip[1], ws.ip[2], ws.ip[3]
                ),
                font_mono(10.5),
                TXT_3,
            ));
        }

        let mut ble_en = self.active().runner.board().radio.ble_enabled;
        if toggle_row(ui, "ble", &mut ble_en, "BLE 5.0", "-42 KB SRAM · BLE ISR") {
            self.set_ble(ble_en);
        }
        if ble_en {
            let bs = self.active().runner.board().radio.ble_status;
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
                    self.active_mut()
                        .runner
                        .board_mut()
                        .inject_ble_rx(msg.as_bytes());
                    self.toast("Sent BLE GATT packet");
                }
            });
            if bs.state != BleState::Connected
                && self.active().runner.board().radio.ble_peer_connected
            {
                self.active_mut().runner.board_mut().radio.ble_status.state = BleState::Connected;
            }
        }

        ui.add_space(8.0);
        section_label(ui, "AXP2101 POWER");
        {
            let board = self.active_mut().runner.board_mut();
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
                    self.active_mut().runner.board_mut().serial_log.clear();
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
                        for line in &self.active().runner.board().serial_log {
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

                        let sb = self.sidebar_expanded;
                        if dock_button(
                            ui,
                            "dock_devices",
                            Icon::Layers,
                            if sb {
                                "Hide devices sidebar"
                            } else {
                                "Show devices sidebar"
                            },
                            sb.then_some(BLUE),
                            BLUE,
                        )
                        .clicked()
                        {
                            self.sidebar_expanded = !sb;
                        }

                        dock_divider(ui);

                        let paused = self.active().paused;
                        let (icon, tip) = if paused {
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
                            "BOOT button  (B)",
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
                        let wifi = self.active().runner.board().radio.wifi_enabled;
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
                        let ble = self.active().runner.board().radio.ble_enabled;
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
                        let mhz = self.active().runner.board().display.qspi_clock_mhz;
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

                        if dock_button(
                            ui,
                            "dock_load",
                            Icon::FolderOpen,
                            "Load .wasm firmware...",
                            None,
                            CYAN,
                        )
                        .clicked()
                        {
                            let idx = self.active_idx;
                            self.pick_and_load_wasm(idx);
                        }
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
        self.handle_dropped_files(ctx);

        let typing = ctx.wants_keyboard_input() || self.renaming_id.is_some();
        let (key_b, key_p, key_space) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::B),
                i.key_pressed(egui::Key::P),
                i.key_pressed(egui::Key::Space),
            )
        });
        if !typing {
            if key_b && self.active().powered_on {
                self.active_mut()
                    .runner
                    .board_mut()
                    .buttons
                    .boot_just_pressed = true;
                self.active_mut().wake_frame_budget();
            }
            if key_p {
                if !self.active().powered_on {
                    let idx = self.active_idx;
                    self.apply_sidebar_action(SidebarAction::TogglePower(idx));
                } else {
                    self.active_mut()
                        .runner
                        .board_mut()
                        .buttons
                        .pwr_just_pressed = true;
                    self.active_mut().wake_frame_budget();
                }
            }
            if key_space {
                self.toggle_pause();
            }
        }

        // Tick ALL powered-on devices & check optional auto-reload on rebuilt `.wasm`
        let active_idx = self.active_idx;
        let mut notice: Option<String> = None;
        for idx in 0..self.devices.len() {
            if let Some(res) = self.devices[idx].check_auto_reload() {
                match res {
                    Ok(msg) => {
                        if idx == active_idx {
                            self.watch.invalidate_texture();
                        }
                        notice = Some(msg);
                    }
                    Err(msg) => notice = Some(msg),
                }
            }
            if let Some(err) = self.devices[idx].step_realtime(idx == active_idx) {
                notice = Some(err);
            }
        }
        if let Some(msg) = notice {
            self.toast(msg);
        }

        self.active_mut().refresh_telemetry();
        let (fps, avg_ms) = self.active().rolling_fps_and_ms();

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| self.draw_canvas(ui, fps));

        self.draw_devices_sidebar(ctx);
        self.draw_inspector(ctx, fps, avg_ms);
        self.draw_dock(ctx);

        ctx.request_repaint();
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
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
            .with_title("espsim — Waveshare ESP32-S3 AMOLED 1.75C Studio")
            .with_inner_size([1360.0, 820.0])
            .with_min_inner_size([960.0, 620.0]),
        ..Default::default()
    };

    let res = eframe::run_native(
        "espsim — Waveshare ESP32-S3 AMOLED 1.75C Studio",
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
