//! Interactive 3D perspective IMU orientation rig for the QMI8658 6-axis sensor.
//!
//! Styled as a modern Apple / AI-studio 3D gizmo:
//! - Rounded dark translucent well with subtle orbital reference ring
//! - Smoothly shaded 3D circular Waveshare 1.75C watch body with directional
//!   diffuse + specular `egui::Mesh` metallic cylinder rim
//! - Front obsidian glass face (subtle accent rim + 12-o'clock dot) and
//!   back brushed titanium plate (recessed optical sensor ring)
//! - Depth-sorted anti-aliased X / Y / Z axis vectors with smooth tip dots & labels
//! - Left-drag tilts Pitch & Roll; Right-drag or Shift-drag rotates Yaw; Double-click resets flat.

use std::f32::consts::TAU;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Mesh, Pos2, Rect, Sense, Shape, Stroke,
    StrokeKind, Vec2,
};
use esp32s3_soc::imu::Imu3dRig;

use super::theme::{self, lerp_color, rgba, white_a, with_alpha};

const CAM_Z: f32 = 4.1_f32;
const PERSP_K: f32 = 3.45_f32;
const WATCH_RADIUS: f32 = 1.0_f32;
const WATCH_HALF_T: f32 = 0.115_f32;
const RIM_SEGS: usize = 60;

/// Renders the interactive 3D Waveshare 1.75C IMU orientation viewport.
///
/// - Left-drag: Pitch & Roll
/// - Right-drag or Shift-drag: Yaw
/// - Double-click: Reset flat
pub fn draw_imu_3d_rig(ui: &mut egui::Ui, imu: &mut Imu3dRig, height: f32) {
    let view_size = Vec2::new(ui.available_width().max(160.0_f32), height.max(96.0_f32));
    let (rect, resp) = ui.allocate_exact_size(view_size, Sense::click_and_drag());

    if resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        let delta = resp.drag_delta();
        let dt = ui.input(|i| i.unstable_dt).max(0.008_f32);
        let yaw_mode = ui.input(|i| i.pointer.secondary_down() || i.modifiers.shift);
        if yaw_mode {
            imu.apply_3d_drag(0.0_f32, 0.0_f32, delta.x, dt);
        } else {
            imu.apply_3d_drag(delta.x, delta.y, 0.0_f32, dt);
        }
    } else if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }

    if resp.double_clicked() {
        imu.reset_flat();
    }

    let painter = ui.painter_at(rect);
    let hover_t = ui.ctx().animate_bool_with_time(
        resp.id.with("imu_well_hov"),
        resp.hovered() || resp.dragged(),
        0.16_f32,
    );

    // 1. Subtle rounded dark translucent well + gentle center studio glow
    draw_well_backdrop(&painter, rect, hover_t);

    // 2. 3D projection setup
    let center = rect.center();
    let scale = (rect.height().min(rect.width()) * 0.345_f32).max(26.0_f32);
    let rot = imu.rotation_matrix();

    // 3. Faint equatorial / orbital reference circle (fixed subtle spatial anchor)
    draw_orbital_reference(&painter, center, scale);

    // 4. Depth-sorted axis vectors split behind/in-front of the watch body
    let axes = compute_axes(&rot, center, scale);
    draw_axes_pass(&painter, &axes, false);

    // 5. Shaded 3D circular Waveshare watch body (rim + visible front/back face)
    draw_3d_watch_body(&painter, &rot, center, scale);

    // 6. Front-facing axis vectors drawn crisply above the watch body
    draw_axes_pass(&painter, &axes, true);

    // 7. Whisper-quiet interactive hint along bottom edge when viewport has room
    if rect.height() >= 120.0_f32 {
        let hint_alpha = if resp.dragged() {
            24_u8
        } else {
            (54.0_f32 + hover_t * 58.0_f32) as u8
        };
        painter.text(
            Pos2::new(rect.center().x, rect.bottom() - 9.0_f32),
            Align2::CENTER_CENTER,
            "Drag Tilt  ·  Shift/Right Yaw  ·  2×Click Reset",
            theme::font_regular(9.5_f32),
            with_alpha(theme::TEXT_SECONDARY, hint_alpha),
        );
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Backdrop & orbital reference
// ─────────────────────────────────────────────────────────────────────────────

fn draw_well_backdrop(painter: &egui::Painter, rect: Rect, hover_t: f32) {
    let radius = CornerRadius::same(14);
    painter.rect_filled(rect, radius, rgba(9, 10, 16, 215));

    // Faint ambient indigo/cyan spotlight behind the 3D watch
    let glow_r = rect.height().min(rect.width()) * 0.56_f32;
    painter.add(Shape::mesh(radial_glow(
        rect.center(),
        Vec2::new(glow_r * 1.15_f32, glow_r * 0.95_f32),
        rgba(79, 139, 255, (14.0_f32 + hover_t * 8.0_f32) as u8),
    )));

    // Crisp hairline border brightening subtly on hover
    let border_col = lerp_color(theme::HAIRLINE, theme::HAIRLINE_STRONG, hover_t * 0.7_f32);
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, border_col),
        StrokeKind::Inside,
    );
}

fn draw_orbital_reference(painter: &egui::Painter, center: Pos2, scale: f32) {
    const ORBIT_SEGS: usize = 64;
    let orbit_r = scale * 1.18_f32;
    let mut ring = Vec::with_capacity(ORBIT_SEGS);
    for i in 0..ORBIT_SEGS {
        let a = (i as f32 / ORBIT_SEGS as f32) * TAU;
        let (sa, ca) = a.sin_cos();
        ring.push(Pos2::new(center.x + ca * orbit_r, center.y + sa * orbit_r));
    }
    painter.add(Shape::closed_line(ring, Stroke::new(1.0_f32, white_a(12))));

    // Faint equatorial ellipse tilted slightly for 3D depth framing
    let mut eq = Vec::with_capacity(ORBIT_SEGS);
    for i in 0..ORBIT_SEGS {
        let a = (i as f32 / ORBIT_SEGS as f32) * TAU;
        let (sa, ca) = a.sin_cos();
        eq.push(Pos2::new(
            center.x + ca * orbit_r,
            center.y + sa * orbit_r * 0.34_f32,
        ));
    }
    painter.add(Shape::closed_line(eq, Stroke::new(0.8_f32, white_a(9))));

    // Subtle cardinal micro-dots around outer orbital ring
    for i in 0..4 {
        let a = (i as f32) * (TAU * 0.25_f32);
        let (sa, ca) = a.sin_cos();
        painter.circle_filled(
            Pos2::new(center.x + ca * orbit_r, center.y + sa * orbit_r),
            1.4_f32,
            white_a(26),
        );
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 3D math & directional studio lighting
// ─────────────────────────────────────────────────────────────────────────────

#[inline]
fn mat3_mul_vec(r: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        r[0][0] * v[0] + r[0][1] * v[1] + r[0][2] * v[2],
        r[1][0] * v[0] + r[1][1] * v[1] + r[1][2] * v[2],
        r[2][0] * v[0] + r[2][1] * v[1] + r[2][2] * v[2],
    ]
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn norm3(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 1e-6_f32 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        [0.0_f32, 0.0_f32, 1.0_f32]
    }
}

#[inline]
fn project_world(w: [f32; 3], center: Pos2, scale: f32) -> Pos2 {
    let persp = PERSP_K / (CAM_Z - w[2]).max(0.85_f32);
    Pos2::new(
        center.x + w[0] * scale * persp,
        center.y + w[1] * scale * persp,
    )
}

#[inline]
fn project_body(rot: &[[f32; 3]; 3], p: [f32; 3], center: Pos2, scale: f32) -> (Pos2, [f32; 3]) {
    let w = mat3_mul_vec(rot, p);
    (project_world(w, center, scale), w)
}

/// Evaluates brushed anodized titanium lighting for a world-space normal.
fn shade_titanium_rim(normal_w: [f32; 3], world_pos: [f32; 3]) -> Color32 {
    let n = norm3(normal_w);
    // Key light from top-left-front (screen Y is downward, so -Y is up)
    let key_l = norm3([-0.55_f32, -0.62_f32, 0.56_f32]);
    // Soft cool rim bounce from bottom-right
    let fill_l = norm3([0.64_f32, 0.48_f32, 0.32_f32]);
    let view_v = norm3([-world_pos[0], -world_pos[1], CAM_Z - world_pos[2]]);

    let ndl_key = dot3(n, key_l).max(0.0_f32);
    let ndl_fill = dot3(n, fill_l).max(0.0_f32);

    // Blinn-Phong metallic specular highlight
    let half_v = norm3([
        key_l[0] + view_v[0],
        key_l[1] + view_v[1],
        key_l[2] + view_v[2],
    ]);
    let spec = dot3(n, half_v).max(0.0_f32).powf(20.0_f32);

    let diffuse = (0.14_f32 + ndl_key * 0.68_f32 + ndl_fill * 0.22_f32).clamp(0.0_f32, 1.0_f32);

    let shadow_col = Color32::from_rgb(22, 25, 34);
    let mid_col = Color32::from_rgb(92, 100, 118);
    let spec_col = Color32::from_rgb(208, 218, 238);

    let base = lerp_color(shadow_col, mid_col, diffuse);
    lerp_color(base, spec_col, (spec * 0.78_f32).clamp(0.0_f32, 1.0_f32))
}

// ─────────────────────────────────────────────────────────────────────────────
// 3D watch body: shaded metallic cylinder rim + front glass + back plate
// ─────────────────────────────────────────────────────────────────────────────

fn draw_3d_watch_body(painter: &egui::Painter, rot: &[[f32; 3]; 3], center: Pos2, scale: f32) {
    let mut front_screen = Vec::with_capacity(RIM_SEGS);
    let mut back_screen = Vec::with_capacity(RIM_SEGS);
    let mut front_world = Vec::with_capacity(RIM_SEGS);
    let mut back_world = Vec::with_capacity(RIM_SEGS);
    let mut rim_normals = Vec::with_capacity(RIM_SEGS);

    for i in 0..RIM_SEGS {
        let ang = (i as f32 / RIM_SEGS as f32) * TAU;
        let (sa, ca) = ang.sin_cos();
        let (pf, wf) = project_body(
            rot,
            [ca * WATCH_RADIUS, sa * WATCH_RADIUS, WATCH_HALF_T],
            center,
            scale,
        );
        let (pb, wb) = project_body(
            rot,
            [ca * WATCH_RADIUS, sa * WATCH_RADIUS, -WATCH_HALF_T],
            center,
            scale,
        );
        let nw = mat3_mul_vec(rot, [ca, sa, 0.0_f32]);

        front_screen.push(pf);
        back_screen.push(pb);
        front_world.push(wf);
        back_world.push(wb);
        rim_normals.push(nw);
    }

    // Exact perspective camera-facing test for the front (+Z) cap
    let front_normal_w = mat3_mul_vec(rot, [0.0_f32, 0.0_f32, 1.0_f32]);
    let front_center_w = mat3_mul_vec(rot, [0.0_f32, 0.0_f32, WATCH_HALF_T]);
    let to_cam_front = norm3([
        -front_center_w[0],
        -front_center_w[1],
        CAM_Z - front_center_w[2],
    ]);
    let front_facing_dot = dot3(front_normal_w, to_cam_front);
    let front_visible = front_facing_dot >= 0.0_f32;

    // 1. Collect & depth-sort metallic cylinder rim quads (proper triangle-strip shading via Mesh)
    struct RimQuad {
        depth_z: f32,
        p_f0: Pos2,
        p_f1: Pos2,
        p_b0: Pos2,
        p_b1: Pos2,
        c_f0: Color32,
        c_f1: Color32,
        c_b0: Color32,
        c_b1: Color32,
    }

    let mut quads = Vec::with_capacity(RIM_SEGS);
    for i in 0..RIM_SEGS {
        let j = (i + 1) % RIM_SEGS;
        let mid_w = [
            0.25_f32
                * (front_world[i][0] + front_world[j][0] + back_world[i][0] + back_world[j][0]),
            0.25_f32
                * (front_world[i][1] + front_world[j][1] + back_world[i][1] + back_world[j][1]),
            0.25_f32
                * (front_world[i][2] + front_world[j][2] + back_world[i][2] + back_world[j][2]),
        ];
        let mid_n = norm3([
            rim_normals[i][0] + rim_normals[j][0],
            rim_normals[i][1] + rim_normals[j][1],
            rim_normals[i][2] + rim_normals[j][2],
        ]);
        let view_dir = norm3([-mid_w[0], -mid_w[1], CAM_Z - mid_w[2]]);

        // Cull strictly back-facing cylinder wall segments while keeping silhouette grazing quads
        if dot3(mid_n, view_dir) < -0.10_f32 {
            continue;
        }

        let c_f0 = shade_titanium_rim(rim_normals[i], front_world[i]);
        let c_f1 = shade_titanium_rim(rim_normals[j], front_world[j]);
        // Slightly darker toward the rear edge for crisp cylindrical depth
        let c_b0 = lerp_color(
            shade_titanium_rim(rim_normals[i], back_world[i]),
            Color32::from_rgb(14, 16, 22),
            0.18_f32,
        );
        let c_b1 = lerp_color(
            shade_titanium_rim(rim_normals[j], back_world[j]),
            Color32::from_rgb(14, 16, 22),
            0.18_f32,
        );

        quads.push(RimQuad {
            depth_z: mid_w[2],
            p_f0: front_screen[i],
            p_f1: front_screen[j],
            p_b0: back_screen[i],
            p_b1: back_screen[j],
            c_f0,
            c_f1,
            c_b0,
            c_b1,
        });
    }

    // Back-to-front painter's sort
    quads.sort_by(|a, b| a.depth_z.total_cmp(&b.depth_z));

    let mut rim_mesh = Mesh::default();
    rim_mesh.reserve_vertices(quads.len() * 4);
    rim_mesh.reserve_triangles(quads.len() * 2);
    for q in &quads {
        let base = rim_mesh.vertices.len() as u32;
        rim_mesh.colored_vertex(q.p_f0, q.c_f0);
        rim_mesh.colored_vertex(q.p_f1, q.c_f1);
        rim_mesh.colored_vertex(q.p_b1, q.c_b1);
        rim_mesh.colored_vertex(q.p_b0, q.c_b0);
        add_cw_triangle(&mut rim_mesh, base, base + 1, base + 2);
        add_cw_triangle(&mut rim_mesh, base, base + 2, base + 3);
    }
    if !rim_mesh.is_empty() {
        painter.add(Shape::mesh(rim_mesh));
    }

    // 2. Draw visible cap on top (handles all orientations smoothly including exact edge-on)
    let facing_mag = front_facing_dot.abs();
    if front_visible {
        draw_front_glass_face(painter, rot, center, scale, &front_screen, facing_mag);
    } else {
        draw_back_metallic_plate(painter, rot, center, scale, &back_screen, facing_mag);
    }
}

/// Ensures consistent CW screen-space winding when adding a triangle to an `egui::Mesh`.
#[inline]
fn add_cw_triangle(mesh: &mut Mesh, a: u32, b: u32, c: u32) {
    let pa = mesh.vertices[a as usize].pos;
    let pb = mesh.vertices[b as usize].pos;
    let pc = mesh.vertices[c as usize].pos;
    let cross = (pb.x - pa.x) * (pc.y - pa.y) - (pb.y - pa.y) * (pc.x - pa.x);
    if cross >= 0.0_f32 {
        mesh.add_triangle(a, b, c);
    } else {
        mesh.add_triangle(a, c, b);
    }
}

/// Builds a smooth triangle-fan disc mesh with consistent winding and per-vertex lighting.
fn build_disc_mesh(
    center_pt: Pos2,
    center_col: Color32,
    ring_pts: &[Pos2],
    ring_col_fn: impl Fn(usize, Pos2) -> Color32,
) -> Mesh {
    let n = ring_pts.len();
    let mut mesh = Mesh::default();
    if n < 3 {
        return mesh;
    }
    mesh.reserve_vertices(n + 1);
    mesh.reserve_triangles(n);
    mesh.colored_vertex(center_pt, center_col);
    for (i, &p) in ring_pts.iter().enumerate() {
        mesh.colored_vertex(p, ring_col_fn(i, p));
    }
    for i in 0..(n as u32) {
        let next = (i + 1) % (n as u32);
        add_cw_triangle(&mut mesh, 0, 1 + i, 1 + next);
    }
    mesh
}

fn draw_front_glass_face(
    painter: &egui::Painter,
    rot: &[[f32; 3]; 3],
    center: Pos2,
    scale: f32,
    rim_pts: &[Pos2],
    facing_mag: f32,
) {
    let (face_c, _) = project_body(rot, [0.0_f32, 0.0_f32, WATCH_HALF_T], center, scale);
    let area = polygon_signed_area(rim_pts).abs();

    // Even when edge-on, a clean hairline stroke seals the front bezel rim cleanly
    if area < 6.0_f32 {
        painter.add(Shape::closed_line(
            rim_pts.to_vec(),
            Stroke::new(1.2_f32, with_alpha(theme::ACCENT_BLUE, 130)),
        ));
        return;
    }

    // Outer metallic chamfer ring on the front face
    let bezel_mesh = build_disc_mesh(face_c, Color32::from_rgb(28, 32, 42), rim_pts, |_, p| {
        let d = (p - face_c).normalized();
        let sheen = ((-d.x * 0.7_f32 - d.y * 0.7_f32) * 0.5_f32 + 0.5_f32).clamp(0.0_f32, 1.0_f32);
        lerp_color(
            Color32::from_rgb(26, 29, 38),
            Color32::from_rgb(94, 104, 126),
            sheen,
        )
    });
    painter.add(Shape::mesh(bezel_mesh));

    // Recessed obsidian AMOLED glass disc (radius 0.89 of case)
    let mut glass_pts = Vec::with_capacity(RIM_SEGS);
    for i in 0..RIM_SEGS {
        let ang = (i as f32 / RIM_SEGS as f32) * TAU;
        let (sa, ca) = ang.sin_cos();
        let (p, _) = project_body(
            rot,
            [ca * 0.89_f32, sa * 0.89_f32, WATCH_HALF_T + 0.004_f32],
            center,
            scale,
        );
        glass_pts.push(p);
    }

    let glass_center_col = Color32::from_rgb(13, 17, 27);
    let glass_mesh = build_disc_mesh(face_c, glass_center_col, &glass_pts, |_, p| {
        let d = (p - face_c).normalized();
        let spec = ((-d.x * 0.72_f32 - d.y * 0.69_f32) * 0.5_f32 + 0.5_f32).powf(2.2_f32);
        lerp_color(
            Color32::from_rgb(8, 10, 17),
            Color32::from_rgb(30, 42, 66),
            spec * (0.55_f32 + 0.45_f32 * facing_mag),
        )
    });
    painter.add(Shape::mesh(glass_mesh));

    // Subtle glowing accent rim around the obsidian glass aperture
    let rim_alpha = (60.0_f32 + 135.0_f32 * facing_mag.sqrt()).min(200.0_f32) as u8;
    painter.add(Shape::closed_line(
        glass_pts,
        Stroke::new(1.15_f32, with_alpha(theme::ACCENT_BLUE, rim_alpha)),
    ));

    // Crisp outer case edge catch-light
    painter.add(Shape::closed_line(
        rim_pts.to_vec(),
        Stroke::new(0.9_f32, white_a((34.0_f32 * facing_mag + 14.0_f32) as u8)),
    ));

    // 12-o'clock orientation dot + subtle 3/6/9 micro-ticks (faded out near edge-on)
    if facing_mag > 0.08_f32 {
        let vis = ((facing_mag - 0.08_f32) / 0.25_f32).clamp(0.0_f32, 1.0_f32);
        let (dot_12, _) = project_body(
            rot,
            [0.0_f32, -0.73_f32, WATCH_HALF_T + 0.01_f32],
            center,
            scale,
        );
        painter.circle_filled(
            dot_12,
            4.8_f32,
            with_alpha(theme::ACCENT_CYAN, (44.0_f32 * vis) as u8),
        );
        painter.circle_filled(
            dot_12,
            2.6_f32,
            with_alpha(theme::ACCENT_CYAN, (235.0_f32 * vis) as u8),
        );

        for tick in [
            [0.75_f32, 0.0_f32],
            [0.0_f32, 0.75_f32],
            [-0.75_f32, 0.0_f32],
        ] {
            let (pt, _) = project_body(
                rot,
                [tick[0], tick[1], WATCH_HALF_T + 0.01_f32],
                center,
                scale,
            );
            painter.circle_filled(pt, 1.3_f32, white_a((58.0_f32 * vis) as u8));
        }
    }
}

fn draw_back_metallic_plate(
    painter: &egui::Painter,
    rot: &[[f32; 3]; 3],
    center: Pos2,
    scale: f32,
    rim_pts: &[Pos2],
    facing_mag: f32,
) {
    let (face_c, _) = project_body(rot, [0.0_f32, 0.0_f32, -WATCH_HALF_T], center, scale);
    let area = polygon_signed_area(rim_pts).abs();

    if area < 6.0_f32 {
        painter.add(Shape::closed_line(
            rim_pts.to_vec(),
            Stroke::new(1.1_f32, Color32::from_rgb(92, 99, 114)),
        ));
        return;
    }

    // Brushed metallic titanium backplate with smooth directional diffuse shading
    let back_mesh = build_disc_mesh(face_c, Color32::from_rgb(46, 50, 62), rim_pts, |_, p| {
        let d = (p - face_c).normalized();
        let l = ((-d.x * 0.65_f32 - d.y * 0.75_f32) * 0.5_f32 + 0.5_f32).clamp(0.0_f32, 1.0_f32);
        lerp_color(
            Color32::from_rgb(28, 31, 40),
            Color32::from_rgb(76, 82, 98),
            l,
        )
    });
    painter.add(Shape::mesh(back_mesh));

    // Machined backplate rim stroke
    painter.add(Shape::closed_line(
        rim_pts.to_vec(),
        Stroke::new(1.0_f32, Color32::from_rgb(104, 112, 130)),
    ));

    // Recessed central sensor dome ring (subtle smartwatch backplate detail)
    if facing_mag > 0.12_f32 {
        let vis = ((facing_mag - 0.12_f32) / 0.25_f32).clamp(0.0_f32, 1.0_f32);
        let mut sensor_pts = Vec::with_capacity(32);
        for i in 0..32 {
            let ang = (i as f32 / 32.0_f32) * TAU;
            let (sa, ca) = ang.sin_cos();
            let (p, _) = project_body(
                rot,
                [ca * 0.34_f32, sa * 0.34_f32, -WATCH_HALF_T - 0.005_f32],
                center,
                scale,
            );
            sensor_pts.push(p);
        }
        let dome_mesh = build_disc_mesh(
            face_c,
            Color32::from_rgb(16, 18, 24),
            &sensor_pts,
            |_, _| Color32::from_rgb(24, 27, 35),
        );
        painter.add(Shape::mesh(dome_mesh));
        painter.add(Shape::closed_line(
            sensor_pts,
            Stroke::new(0.9_f32, white_a((36.0_f32 * vis) as u8)),
        ));
        painter.circle_filled(
            face_c,
            2.2_f32,
            with_alpha(theme::ACCENT_MINT, (110.0_f32 * vis) as u8),
        );
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Clean anti-aliased X / Y / Z axis vectors
// ─────────────────────────────────────────────────────────────────────────────

struct ProjectedAxis {
    origin: Pos2,
    tip: Pos2,
    tip_z: f32,
    color: Color32,
    label: &'static str,
}

fn compute_axes(rot: &[[f32; 3]; 3], center: Pos2, scale: f32) -> [ProjectedAxis; 3] {
    let (origin, _) = project_body(rot, [0.0_f32, 0.0_f32, 0.0_f32], center, scale);
    let specs = [
        ([1.28_f32, 0.0_f32, 0.0_f32], theme::ACCENT_CORAL, "X"),
        ([0.0_f32, 1.28_f32, 0.0_f32], theme::ACCENT_MINT, "Y"),
        ([0.0_f32, 0.0_f32, 1.28_f32], theme::ACCENT_BLUE, "Z"),
    ];

    let mut out = [
        ProjectedAxis {
            origin,
            tip: origin,
            tip_z: 0.0_f32,
            color: theme::ACCENT_CORAL,
            label: "X",
        },
        ProjectedAxis {
            origin,
            tip: origin,
            tip_z: 0.0_f32,
            color: theme::ACCENT_MINT,
            label: "Y",
        },
        ProjectedAxis {
            origin,
            tip: origin,
            tip_z: 0.0_f32,
            color: theme::ACCENT_BLUE,
            label: "Z",
        },
    ];

    for (idx, (vec, color, label)) in specs.into_iter().enumerate() {
        let (tip, w) = project_body(rot, vec, center, scale);
        out[idx] = ProjectedAxis {
            origin,
            tip,
            tip_z: w[2],
            color,
            label,
        };
    }
    out
}

fn draw_axes_pass(painter: &egui::Painter, axes: &[ProjectedAxis; 3], front_pass: bool) {
    for ax in axes {
        let is_front = ax.tip_z >= 0.0_f32;
        if is_front != front_pass {
            continue;
        }
        let alpha = if is_front { 230_u8 } else { 96_u8 };
        let shaft_col = with_alpha(ax.color, alpha);
        let dir = ax.tip - ax.origin;
        let len = dir.length();

        if len > 2.0_f32 {
            painter.line_segment(
                [ax.origin, ax.tip],
                Stroke::new(if is_front { 1.65_f32 } else { 1.2_f32 }, shaft_col),
            );
        }

        // Smooth tip glow + crisp dot
        if is_front {
            painter.circle_filled(ax.tip, 5.2_f32, with_alpha(ax.color, 36));
        }
        painter.circle_filled(ax.tip, if is_front { 2.8_f32 } else { 2.2_f32 }, shaft_col);

        // Clean label offset slightly past the tip so it never collides with the dot
        let label_dir = if len > 1.0_f32 {
            dir / len
        } else {
            Vec2::new(0.0_f32, -1.0_f32)
        };
        let label_pos = ax.tip + label_dir * 9.5_f32;
        painter.text(
            label_pos,
            Align2::CENTER_CENTER,
            ax.label,
            theme::font_semibold(9.5_f32),
            with_alpha(ax.color, if is_front { 245 } else { 130 }),
        );
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Small mesh helpers
// ─────────────────────────────────────────────────────────────────────────────

fn polygon_signed_area(pts: &[Pos2]) -> f32 {
    let mut area = 0.0_f32;
    let n = pts.len();
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        area += a.x * b.y - b.x * a.y;
    }
    area * 0.5_f32
}

fn radial_glow(center: Pos2, radii: Vec2, color: Color32) -> Mesh {
    const RINGS: usize = 8;
    const SEGS: usize = 40;
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(1 + RINGS * SEGS);
    mesh.reserve_triangles(SEGS * (1 + 2 * (RINGS - 1)));
    mesh.colored_vertex(center, color);

    for ring in 1..=RINGS {
        let t = ring as f32 / RINGS as f32;
        let x = (1.0_f32 - t * t).max(0.0_f32);
        let c = color.gamma_multiply(x * x * x);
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
