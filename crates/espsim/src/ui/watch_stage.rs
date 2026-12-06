//! Studio-lit circular Waveshare ESP32-S3-Touch-AMOLED-1.75C hero stage.
//!
//! Renders the 466×466 circular AMOLED display inside a machined anodized titanium
//! CNC chassis with GPU-interpolated directional metallic shading, sub-pixel
//! anti-aliased circular glass aperture masking, tactile side buttons (`BOOT` / `PWR`),
//! and accurate CST9217 capacitive touch feedback.

use std::f32::consts::{PI, TAU};

use eframe::egui::{
    self, Align2, Color32, ColorImage, Mesh, Pos2, Rect, Sense, Shape, Stroke, TextureHandle,
    TextureOptions, Vec2,
};
use waveshare_175c_hal::hw::{DISPLAY_HEIGHT, DISPLAY_PIXELS, DISPLAY_RADIUS, DISPLAY_WIDTH};
use waveshare_175c_hal::types::{TouchPoint, TouchState};

use crate::runner::EmulatorRunner;

use super::theme::{self, lerp_color, white_a};

/// Interaction outcomes reported by [`WatchSurfaceRenderer::draw_watch_hero`] each frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct WatchInteraction {
    pub boot_clicked: bool,
    pub pwr_clicked: bool,
    pub woke: bool,
}

/// Manages the 466×466 sub-pixel anti-aliased AMOLED texture pipeline and renders
/// the center circular Waveshare 1.75C watch showcase.
pub struct WatchSurfaceRenderer {
    display_texture: Option<TextureHandle>,
    /// Precomputed 466×466 radial alpha mask with smooth 1.5 px feathering (`r = 232.0..233.5`).
    circle_alpha_mask: Vec<u8>,
    pixel_scratch: Vec<u8>,
    last_uploaded_frame: u64,
    last_uploaded_mask: bool,
    last_uploaded_tear: bool,

    /// Whether to paint a coral-red horizontal scanline highlight when CO5300 tearing occurs.
    pub show_tear_line: bool,

    // Touch feedback state
    touch_active: bool,
    last_touch_pos: Option<Pos2>,
    touch_press_time: f64,
    touch_release_time: f64,
}

impl Default for WatchSurfaceRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl WatchSurfaceRenderer {
    /// Creates a new watch renderer and precomputes the 466×466 sub-pixel anti-aliased
    /// circular aperture alpha mask.
    pub fn new() -> Self {
        let mut circle_alpha_mask = vec![0_u8; DISPLAY_PIXELS];
        let center = DISPLAY_RADIUS as f32;
        let inner_r = 232.0_f32;
        let feather_w = 1.5_f32; // Smooth transition across r = 232.0..233.5

        for y in 0..DISPLAY_HEIGHT {
            let dy = (y as f32) + 0.5_f32 - center;
            let row_off = (y as usize) * (DISPLAY_WIDTH as usize);
            for x in 0..DISPLAY_WIDTH {
                let dx = (x as f32) + 0.5_f32 - center;
                let dist = (dx * dx + dy * dy).sqrt();
                let alpha = if dist <= inner_r {
                    255_u8
                } else if dist >= inner_r + feather_w {
                    0_u8
                } else {
                    let t = ((dist - inner_r) / feather_w).clamp(0.0_f32, 1.0_f32);
                    let smooth = t * t * (3.0_f32 - 2.0_f32 * t);
                    ((1.0_f32 - smooth) * 255.0_f32 + 0.5_f32) as u8
                };
                circle_alpha_mask[row_off + (x as usize)] = alpha;
            }
        }

        Self {
            display_texture: None,
            circle_alpha_mask,
            pixel_scratch: vec![0_u8; DISPLAY_PIXELS * 4],
            last_uploaded_frame: u64::MAX,
            last_uploaded_mask: true,
            last_uploaded_tear: true,
            show_tear_line: true,
            touch_active: false,
            last_touch_pos: None,
            touch_press_time: -10.0_f64,
            touch_release_time: -10.0_f64,
        }
    }

    /// Forces a fresh texture upload on the next draw (used when switching devices or reloading).
    pub fn invalidate_texture(&mut self) {
        self.last_uploaded_frame = u64::MAX;
    }

    /// Explicitly uploads the CO5300 framebuffer texture if dirty (frame index, mask, or tear setting changed).
    pub fn sync_texture(
        &mut self,
        ctx: &egui::Context,
        runner: &EmulatorRunner,
        circular_mask: bool,
    ) {
        let board = runner.board();
        let frame_idx = board.frame_index;
        if self.display_texture.is_some()
            && self.last_uploaded_frame == frame_idx
            && self.last_uploaded_mask == circular_mask
            && self.last_uploaded_tear == self.show_tear_line
        {
            return;
        }

        let rgba = &board.display.presented_rgba;
        if rgba.len() == self.pixel_scratch.len() {
            self.pixel_scratch.copy_from_slice(rgba);
        } else {
            self.pixel_scratch.fill(0);
        }

        // Optional CO5300 tear-line highlight (2 px crisp coral band)
        if self.show_tear_line {
            if let Some(tear_y) = board.display.last_tear_row {
                let last_tears = board.history.back().map(|m| m.tearing_events).unwrap_or(0);
                if last_tears > 0 && tear_y < DISPLAY_HEIGHT {
                    let y_end = (tear_y + 2).min(DISPLAY_HEIGHT);
                    for y in tear_y..y_end {
                        let row_off = (y as usize) * (DISPLAY_WIDTH as usize);
                        for x in 0..DISPLAY_WIDTH {
                            let idx = (row_off + (x as usize)) * 4;
                            self.pixel_scratch[idx] = 251;
                            self.pixel_scratch[idx + 1] = 88;
                            self.pixel_scratch[idx + 2] = 104;
                            self.pixel_scratch[idx + 3] = 255;
                        }
                    }
                }
            }
        }

        // Apply sub-pixel anti-aliased circular aperture mask
        if circular_mask {
            for (i, &mask_a) in self.circle_alpha_mask.iter().enumerate() {
                if mask_a == 255 {
                    continue;
                }
                let off = i * 4;
                if mask_a == 0 {
                    self.pixel_scratch[off] = 0;
                    self.pixel_scratch[off + 1] = 0;
                    self.pixel_scratch[off + 2] = 0;
                    self.pixel_scratch[off + 3] = 0;
                } else {
                    let orig_a = self.pixel_scratch[off + 3] as u16;
                    self.pixel_scratch[off + 3] = ((orig_a * (mask_a as u16) + 127) / 255) as u8;
                }
            }
        }

        let image = ColorImage::from_rgba_unmultiplied(
            [DISPLAY_WIDTH as usize, DISPLAY_HEIGHT as usize],
            &self.pixel_scratch,
        );
        match &mut self.display_texture {
            Some(tex) => tex.set(image, TextureOptions::LINEAR),
            None => {
                self.display_texture =
                    Some(ctx.load_texture("co5300_amoled_175c", image, TextureOptions::LINEAR));
            }
        }

        self.last_uploaded_frame = frame_idx;
        self.last_uploaded_mask = circular_mask;
        self.last_uploaded_tear = self.show_tear_line;
    }

    /// Renders the Waveshare 1.75C circular watch centered EXACTLY at `center` with
    /// studio lighting, CNC anodized titanium bezel, curved glass sheen, tactile side
    /// buttons (`BOOT` and `PWR`), and CST9217 capacitive touch interaction.
    pub fn draw_watch_hero(
        &mut self,
        ui: &mut egui::Ui,
        runner: &mut EmulatorRunner,
        center: Pos2,
        watch_diameter: f32,
        circular_mask: bool,
    ) -> WatchInteraction {
        let ctx = ui.ctx().clone();
        self.sync_texture(&ctx, runner, circular_mask);

        let painter = ui.painter().clone();
        let screen_r = (watch_diameter * 0.5_f32).max(40.0_f32);
        let glass_pad = (watch_diameter * 0.024_f32).clamp(6.5_f32, 12.0_f32);
        let bezel_thick = (watch_diameter * 0.032_f32).clamp(9.0_f32, 15.0_f32);
        let glass_r = screen_r + glass_pad;
        let bezel_inner_r = glass_r + 1.2_f32;
        let case_r = bezel_inner_r + bezel_thick;

        // 1. Soft studio ambient halo + grounded elliptical contact shadow underneath
        draw_studio_backdrop_and_shadow(&painter, center, case_r);

        // 2. Sculpted tactile side buttons (BOOT upper-right, PWR lower-right)
        // Drawn right before the outer case so their bases nest seamlessly into the CNC rim.
        let boot_btn = draw_side_button(
            ui,
            &painter,
            center,
            case_r,
            -23.0_f32.to_radians(),
            "btn_watch_boot",
            "BOOT",
            theme::ACCENT_BLUE,
        );
        let pwr_btn = draw_side_button(
            ui,
            &painter,
            center,
            case_r,
            23.0_f32.to_radians(),
            "btn_watch_pwr",
            "PWR",
            theme::ACCENT_AMBER,
        );

        // 3. Multi-ring machined anodized titanium / space-black CNC bezel
        draw_cnc_titanium_bezel(&painter, center, screen_r, glass_r, bezel_inner_r, case_r);

        // 4. 466×466 AMOLED screen + capacitive CST9217 touch zone
        let screen_rect = Rect::from_center_size(center, Vec2::splat(watch_diameter));
        let screen_resp = ui.interact(
            screen_rect,
            ui.id().with("amoled_touch_surface"),
            Sense::click_and_drag(),
        );

        if let Some(tex) = &self.display_texture {
            painter.image(
                tex.id(),
                screen_rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0_f32, 1.0_f32)),
                Color32::WHITE,
            );
        }

        // 5. Crisp inner glass aperture hairline + ultra-subtle top-left curved glass sheen
        if circular_mask {
            draw_glass_finishing(&painter, center, screen_r);
        } else {
            painter.rect_stroke(
                screen_rect,
                egui::CornerRadius::same(2),
                Stroke::new(1.0_f32, white_a(20)),
                egui::StrokeKind::Outside,
            );
        }

        // 6. Accurate (0..465, 0..465) CST9217 touch tracking & frosted ripple feedback
        let now_s = ui.input(|i| i.time);
        let mut touch_woke = false;
        let pointer_down = screen_resp.is_pointer_button_down_on();

        if pointer_down {
            if let Some(pos) = screen_resp.interact_pointer_pos() {
                let within_aperture = !circular_mask
                    || self.touch_active
                    || (pos - center).length() <= screen_r + 3.0_f32;
                if within_aperture {
                    if !self.touch_active {
                        self.touch_press_time = now_s;
                        touch_woke = true;
                    }
                    self.touch_active = true;
                    self.last_touch_pos = Some(pos);

                    let tx = ((pos.x - screen_rect.left()) / watch_diameter * 466.0_f32)
                        .clamp(0.0_f32, 465.0_f32) as u16;
                    let ty = ((pos.y - screen_rect.top()) / watch_diameter * 466.0_f32)
                        .clamp(0.0_f32, 465.0_f32) as u16;

                    runner.board_mut().touch = TouchState {
                        count: 1,
                        points: [
                            TouchPoint {
                                active: true,
                                id: 0,
                                x: tx,
                                y: ty,
                            },
                            TouchPoint::default(),
                        ],
                    };
                }
            }
        } else {
            if self.touch_active {
                self.touch_active = false;
                self.touch_release_time = now_s;
            }
            runner.board_mut().touch = TouchState::default();
        }

        // Draw translucent frosted touch ripple ring (active or smoothly fading after release)
        if let Some(pos) = self.last_touch_pos {
            let since_press = (now_s - self.touch_press_time).max(0.0_f64) as f32;
            let since_release = (now_s - self.touch_release_time).max(0.0_f64) as f32;
            if self.touch_active || since_release < 0.22_f32 {
                let alpha_scale = if self.touch_active {
                    (since_press / 0.08_f32).clamp(0.35_f32, 1.0_f32)
                } else {
                    1.0_f32 - (since_release / 0.22_f32).clamp(0.0_f32, 1.0_f32)
                };
                let expand = if self.touch_active {
                    10.5_f32 + (since_press * 4.0_f32).sin().abs() * 1.2_f32
                } else {
                    11.0_f32 + (since_release / 0.22_f32) * 14.0_f32
                };
                draw_touch_ripple(&painter, pos, expand, alpha_scale);
            }
        }

        // 7. Commit physical button states to virtual board
        let boot_clicked = boot_btn.clicked;
        let pwr_clicked = pwr_btn.clicked;
        let woke = boot_clicked || pwr_clicked || touch_woke;
        {
            let buttons = &mut runner.board_mut().buttons;
            buttons.boot_pressed = boot_btn.down;
            buttons.pwr_pressed = pwr_btn.down;
            if boot_clicked {
                buttons.boot_just_pressed = true;
            }
            if pwr_clicked {
                buttons.pwr_just_pressed = true;
            }
        }

        WatchInteraction {
            boot_clicked,
            pwr_clicked,
            woke,
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Studio lighting, CNC bezel & glass primitives (GPU-interpolated Mesh)
// ─────────────────────────────────────────────────────────────────────────────

struct SideButtonState {
    down: bool,
    clicked: bool,
}

#[inline]
fn glow_falloff(t: f32) -> f32 {
    let x = (1.0_f32 - t * t).max(0.0_f32);
    x * x * x
}

#[inline]
fn fade_color(c: Color32, f: f32) -> Color32 {
    c.gamma_multiply(f.clamp(0.0_f32, 1.0_f32))
}

/// Smooth elliptical radial gradient mesh fading from `color` at center to transparent at rim.
fn radial_ellipse_mesh(center: Pos2, radii: Vec2, color: Color32) -> Mesh {
    const RINGS: usize = 12;
    const SEGS: usize = 64;
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(1 + RINGS * SEGS);
    mesh.reserve_triangles(SEGS * (1 + 2 * (RINGS - 1)));
    mesh.colored_vertex(center, color);

    for ring in 1..=RINGS {
        let t = (ring as f32 / RINGS as f32).powf(0.85_f32);
        let c = fade_color(color, glow_falloff(t));
        for s in 0..SEGS {
            let a = (s as f32 / SEGS as f32) * TAU;
            let (sa, ca) = a.sin_cos();
            mesh.colored_vertex(
                Pos2::new(center.x + ca * radii.x * t, center.y + sa * radii.y * t),
                c,
            );
        }
    }

    let seg = SEGS as u32;
    for s in 0..seg {
        mesh.add_triangle(0, 1 + s, 1 + (s + 1) % seg);
    }
    for ring in 0..(RINGS as u32 - 1) {
        let a0 = 1 + ring * seg;
        let b0 = a0 + seg;
        for s in 0..seg {
            let s1 = (s + 1) % seg;
            mesh.add_triangle(a0 + s, b0 + s, b0 + s1);
            mesh.add_triangle(a0 + s, b0 + s1, a0 + s1);
        }
    }
    mesh
}

/// Smooth annular ring mesh with per-vertex directional color function `color_at(angle, is_outer)`.
fn annulus_mesh(
    center: Pos2,
    r_in: f32,
    r_out: f32,
    segs: usize,
    color_at: impl Fn(f32, bool) -> Color32,
) -> Mesh {
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(segs * 2);
    mesh.reserve_triangles(segs * 2);

    for s in 0..segs {
        let a = (s as f32 / segs as f32) * TAU;
        let (sa, ca) = a.sin_cos();
        let p_in = Pos2::new(center.x + ca * r_in, center.y + sa * r_in);
        let p_out = Pos2::new(center.x + ca * r_out, center.y + sa * r_out);
        mesh.colored_vertex(p_in, color_at(a, false));
        mesh.colored_vertex(p_out, color_at(a, true));
    }

    let n = segs as u32;
    for s in 0..n {
        let s1 = (s + 1) % n;
        let i0 = s * 2;
        let o0 = i0 + 1;
        let i1 = s1 * 2;
        let o1 = i1 + 1;
        mesh.add_triangle(i0, o0, o1);
        mesh.add_triangle(i0, o1, i1);
    }
    mesh
}

/// Renders the ambient studio key halo and layered contact shadow beneath the watch case.
fn draw_studio_backdrop_and_shadow(painter: &egui::Painter, center: Pos2, case_r: f32) {
    // Subtle studio rim-light aura behind the dark titanium silhouette
    let halo_center = Pos2::new(center.x - case_r * 0.08_f32, center.y - case_r * 0.10_f32);
    painter.add(Shape::mesh(radial_ellipse_mesh(
        halo_center,
        Vec2::splat(case_r * 1.48_f32),
        theme::rgba(79, 139, 255, 22),
    )));
    painter.add(Shape::mesh(radial_ellipse_mesh(
        Pos2::new(center.x + case_r * 0.14_f32, center.y + case_r * 0.14_f32),
        Vec2::splat(case_r * 1.24_f32),
        theme::rgba(56, 189, 248, 12),
    )));

    // Wide soft penumbra shadow floating below the watch
    painter.add(Shape::mesh(radial_ellipse_mesh(
        Pos2::new(center.x, center.y + case_r * 0.13_f32),
        Vec2::new(case_r * 1.24_f32, case_r * 1.18_f32),
        theme::black_a(125),
    )));

    // Tight grounded contact umbra right beneath the titanium chassis
    painter.add(Shape::mesh(radial_ellipse_mesh(
        Pos2::new(center.x, center.y + case_r * 0.05_f32),
        Vec2::new(case_r * 1.06_f32, case_r * 1.05_f32),
        theme::black_a(155),
    )));
}

/// Evaluates directional metallic shading for an anodized space-black / titanium bezel angle.
/// Key studio light arrives from top-left (`-135°`), subtle cool fill bounce at bottom-right (`+45°`).
#[inline]
fn metallic_factor(angle: f32, light_angle: f32) -> f32 {
    let diff = angle - light_angle;
    let primary = (diff.cos() * 0.5_f32 + 0.5_f32).powf(1.65_f32);
    let spec = diff.cos().max(0.0_f32).powf(6.0_f32);
    let bounce = (angle - (light_angle + PI))
        .cos()
        .max(0.0_f32)
        .powf(2.4_f32)
        * 0.22_f32;
    (primary * 0.72_f32 + spec * 0.42_f32 + bounce).clamp(0.0_f32, 1.0_f32)
}

/// Renders the multi-ring machined anodized titanium / space-black CNC bezel and recessed obsidian glass.
fn draw_cnc_titanium_bezel(
    painter: &egui::Painter,
    center: Pos2,
    screen_r: f32,
    glass_r: f32,
    bezel_inner_r: f32,
    case_r: f32,
) {
    const SEGS: usize = 128;
    let key_angle = -135.0_f32.to_radians();
    let feather = (1.0_f32 / painter.pixels_per_point().max(0.5_f32)).clamp(0.6_f32, 1.4_f32);

    // Outer chamfer highlight colors (anodized titanium)
    let rim_dark = Color32::from_rgb(24, 26, 34);
    let rim_mid = Color32::from_rgb(66, 72, 88);
    let rim_spec = Color32::from_rgb(164, 174, 198);

    // Brushed body colors (deep space-black graphite)
    let body_dark = Color32::from_rgb(18, 20, 26);
    let body_light = Color32::from_rgb(58, 63, 76);

    // 1. Soft 1px outer anti-aliased silhouette feather
    painter.add(Shape::mesh(annulus_mesh(
        center,
        case_r - 0.3_f32,
        case_r + feather,
        SEGS,
        |a, is_outer| {
            if is_outer {
                Color32::TRANSPARENT
            } else {
                let m = metallic_factor(a, key_angle);
                lerp_color(rim_dark, rim_mid, m)
            }
        },
    )));

    // 2. Outer CNC machined bevel chamfer (catches crisp studio specular along top-left)
    let chamfer_in = case_r - 2.6_f32;
    painter.add(Shape::mesh(annulus_mesh(
        center,
        chamfer_in,
        case_r,
        SEGS,
        |a, is_outer| {
            let m = metallic_factor(a, key_angle);
            let col = if m < 0.55_f32 {
                lerp_color(rim_dark, rim_mid, m / 0.55_f32)
            } else {
                lerp_color(rim_mid, rim_spec, (m - 0.55_f32) / 0.45_f32)
            };
            if is_outer {
                lerp_color(col, rim_dark, 0.25_f32)
            } else {
                col
            }
        },
    )));

    // 3. Main brushed anodized titanium bezel band
    let inner_lip_out = bezel_inner_r + 1.8_f32;
    painter.add(Shape::mesh(annulus_mesh(
        center,
        inner_lip_out,
        chamfer_in,
        SEGS,
        |a, is_outer| {
            let m = metallic_factor(a, key_angle);
            let outer_col = lerp_color(body_dark, body_light, m);
            let inner_col = lerp_color(
                Color32::from_rgb(13, 15, 20),
                Color32::from_rgb(42, 46, 56),
                m,
            );
            if is_outer {
                outer_col
            } else {
                inner_col
            }
        },
    )));

    // 4. Inner machined recess chamfer (inverted light catches subtle opposite-side bottom-right sheen)
    painter.add(Shape::mesh(annulus_mesh(
        center,
        glass_r - 0.4_f32,
        inner_lip_out,
        SEGS,
        |a, is_outer| {
            let inv_m = metallic_factor(a, key_angle + PI);
            if is_outer {
                lerp_color(
                    Color32::from_rgb(9, 10, 14),
                    Color32::from_rgb(76, 82, 98),
                    inv_m * 0.75_f32,
                )
            } else {
                Color32::from_rgb(5, 6, 9)
            }
        },
    )));

    // 5. Recessed obsidian 2.5D glass surround behind the circular AMOLED panel
    painter.circle_filled(center, glass_r, Color32::from_rgb(5, 6, 9));

    // Faint ambient glass depth gradient inside the black bezel ring (between screen_r and glass_r)
    painter.add(Shape::mesh(annulus_mesh(
        center,
        (screen_r - 1.5_f32).max(1.0_f32),
        glass_r,
        SEGS,
        |a, is_outer| {
            let m = metallic_factor(a, key_angle);
            if is_outer {
                lerp_color(
                    Color32::from_rgb(5, 6, 9),
                    Color32::from_rgb(18, 21, 29),
                    m * 0.65_f32,
                )
            } else {
                Color32::from_rgb(4, 5, 8)
            }
        },
    )));
}

/// Draws a delicate inner aperture hairline and an ultra-subtle curved top-left glass sheen arc.
fn draw_glass_finishing(painter: &egui::Painter, center: Pos2, screen_r: f32) {
    const SEGS: usize = 96;
    let key_angle = -135.0_f32.to_radians();

    // Subtle directional glass rim hairline
    painter.add(Shape::mesh(annulus_mesh(
        center,
        screen_r - 0.4_f32,
        screen_r + 0.9_f32,
        SEGS,
        |a, is_outer| {
            if is_outer {
                Color32::TRANSPARENT
            } else {
                let m = metallic_factor(a, key_angle);
                let alpha = (4.0_f32 + m * 22.0_f32) as u8;
                white_a(alpha)
            }
        },
    )));

    // Ultra-subtle curved top-left sapphire glass specular arc (faint enough never to wash out AMOLED)
    const ARC_SEGS: usize = 40;
    let start_ang = -162.0_f32.to_radians();
    let end_ang = -68.0_f32.to_radians();
    let r_inner = screen_r * 0.905_f32;
    let r_mid = screen_r * 0.962_f32;
    let r_outer = screen_r * 0.992_f32;

    let mut mesh = Mesh::default();
    mesh.reserve_vertices((ARC_SEGS + 1) * 3);
    mesh.reserve_triangles(ARC_SEGS * 4);

    for i in 0..=ARC_SEGS {
        let u = i as f32 / ARC_SEGS as f32;
        let a = start_ang + (end_ang - start_ang) * u;
        let (sa, ca) = a.sin_cos();

        // Smooth bell envelope along arc (0 at ends, 1 at center)
        let env = (u * PI).sin().powf(1.5_f32);
        let peak_alpha = (env * 15.0_f32 + 0.5_f32) as u8;

        let p_in = Pos2::new(center.x + ca * r_inner, center.y + sa * r_inner);
        let p_mid = Pos2::new(center.x + ca * r_mid, center.y + sa * r_mid);
        let p_out = Pos2::new(center.x + ca * r_outer, center.y + sa * r_outer);

        mesh.colored_vertex(p_in, Color32::TRANSPARENT);
        mesh.colored_vertex(p_mid, white_a(peak_alpha));
        mesh.colored_vertex(p_out, Color32::TRANSPARENT);
    }

    for i in 0..(ARC_SEGS as u32) {
        let b0 = i * 3;
        let b1 = (i + 1) * 3;
        // Inner-to-mid strip
        mesh.add_triangle(b0, b0 + 1, b1 + 1);
        mesh.add_triangle(b0, b1 + 1, b1);
        // Mid-to-outer strip
        mesh.add_triangle(b0 + 1, b0 + 2, b1 + 2);
        mesh.add_triangle(b0 + 1, b1 + 2, b1 + 1);
    }

    painter.add(Shape::mesh(mesh));
}

/// Renders one sleek sculpted metallic side button flush along the right edge of the CNC watch case.
#[allow(clippy::too_many_arguments)]
fn draw_side_button(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    center: Pos2,
    case_r: f32,
    angle_rad: f32,
    id_salt: &str,
    label: &str,
    press_accent: Color32,
) -> SideButtonState {
    let (sa, ca) = angle_rad.sin_cos();
    let radial = Vec2::new(ca, sa);
    let tangent = Vec2::new(-sa, ca);

    let btn_len = (case_r * 0.21_f32).clamp(32.0_f32, 50.0_f32);
    let btn_protrude = (case_r * 0.036_f32).clamp(6.5_f32, 9.5_f32);
    let btn_embed = 5.0_f32;

    // Generous interactive hit box covering the tactile side button
    let hit_center = center + radial * (case_r + btn_protrude * 0.35_f32);
    let hit_rect = Rect::from_center_size(
        hit_center,
        Vec2::new(btn_protrude * 2.6_f32 + 8.0_f32, btn_len + 8.0_f32),
    );
    let resp = ui.interact(hit_rect, ui.id().with(id_salt), Sense::click());
    let down = resp.is_pointer_button_down_on();
    let hovered = resp.hovered();

    let hover_t = ui.ctx().animate_bool_with_time(
        ui.id().with(id_salt).with("hov"),
        hovered || down,
        0.14_f32,
    );
    let press_t =
        ui.ctx()
            .animate_bool_with_time(ui.id().with(id_salt).with("prs"), down, 0.08_f32);

    // Subtle inward tactile press travel
    let travel = press_t * 2.0_f32;
    let r_inner = case_r - btn_embed;
    let r_outer = case_r + btn_protrude - travel;
    let half_l = btn_len * 0.5_f32;
    let cap_r = 2.6_f32;

    // Build contoured capsule polygon aligned tangentially to the watch rim
    let mut poly = Vec::with_capacity(16);
    // Inner-top to outer-top with small rounded outer corners
    poly.push(center + radial * r_inner - tangent * half_l);
    poly.push(center + radial * (r_outer - cap_r) - tangent * half_l);
    for step in 1..=4 {
        let th = -PI * 0.5_f32 + (step as f32 / 4.0_f32) * (PI * 0.5_f32);
        let (st, ct) = th.sin_cos();
        poly.push(
            center
                + radial * (r_outer - cap_r + ct * cap_r)
                + tangent * (-half_l + cap_r + st * cap_r),
        );
    }
    for step in 0..=4 {
        let th = (step as f32 / 4.0_f32) * (PI * 0.5_f32);
        let (st, ct) = th.sin_cos();
        poly.push(
            center
                + radial * (r_outer - cap_r + ct * cap_r)
                + tangent * (half_l - cap_r + st * cap_r),
        );
    }
    poly.push(center + radial * r_inner + tangent * half_l);

    // Shaded metallic button mesh (brighter top specular edge, deep anodized base)
    let base_top = lerp_color(
        Color32::from_rgb(92, 99, 116),
        Color32::from_rgb(138, 148, 172),
        hover_t,
    );
    let base_bot = lerp_color(
        Color32::from_rgb(30, 33, 42),
        Color32::from_rgb(54, 60, 74),
        hover_t,
    );
    let top_col = lerp_color(base_top, press_accent, press_t * 0.80_f32);
    let bot_col = lerp_color(base_bot, press_accent, press_t * 0.45_f32);

    let mut mesh = Mesh::default();
    let n = poly.len();
    mesh.reserve_vertices(n);
    mesh.reserve_triangles(n.saturating_sub(2));
    for &p in &poly {
        let along_t = ((p - center).dot(tangent) / half_l) * 0.5_f32 + 0.5_f32;
        mesh.colored_vertex(p, lerp_color(top_col, bot_col, along_t));
    }
    for i in 1..(n as u32 - 1) {
        mesh.add_triangle(0, i, i + 1);
    }
    painter.add(Shape::mesh(mesh));

    // Subtle crisp metallic edge highlight along outer face
    let stroke_col = lerp_color(
        white_a(36),
        theme::with_alpha(press_accent, 210),
        (hover_t * 0.35_f32 + press_t * 0.65_f32).clamp(0.0_f32, 1.0_f32),
    );
    painter.add(Shape::closed_line(poly, Stroke::new(1.0_f32, stroke_col)));

    // Minimalist micro-label: barely-there at rest, crisp on hover
    let label_alpha = (46.0_f32 + hover_t * 175.0_f32) as u8;
    let label_col = if down {
        press_accent
    } else {
        theme::with_alpha(theme::TEXT_PRIMARY, label_alpha)
    };
    let label_pos = center + radial * (case_r + btn_protrude + 10.0_f32);
    painter.text(
        label_pos,
        Align2::LEFT_CENTER,
        label,
        theme::font_medium(9.5_f32),
        label_col,
    );

    SideButtonState {
        down,
        clicked: resp.clicked(),
    }
}

/// Renders a refined frosted translucent touch ripple ring on the AMOLED glass.
fn draw_touch_ripple(painter: &egui::Painter, pos: Pos2, radius: f32, alpha_scale: f32) {
    let s = alpha_scale.clamp(0.0_f32, 1.0_f32);
    if s <= 0.01_f32 {
        return;
    }

    // Soft translucent frosted inner glow
    painter.add(Shape::mesh(radial_ellipse_mesh(
        pos,
        Vec2::splat(radius * 1.45_f32),
        white_a((46.0_f32 * s) as u8),
    )));

    // Crisp outer translucent glass ring
    painter.circle_stroke(
        pos,
        radius,
        Stroke::new(1.5_f32, white_a((165.0_f32 * s) as u8)),
    );
    // Tiny center contact dot
    painter.circle_filled(pos, 2.2_f32, white_a((190.0_f32 * s) as u8));
}
