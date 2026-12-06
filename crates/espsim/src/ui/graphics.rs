//! GPU-interpolated vector graphics primitives built on `egui::Mesh`:
//! ambient aurora background, frosted-glass surfaces, Catmull-Rom frametime curve,
//! gradient progress bars and a crisp hand-built vector icon set.
//!
//! All gradients are per-vertex colour meshes (interpolated by the GPU rasteriser), with
//! manual 1-physical-pixel feather rings on hard edges so shapes stay anti-aliased even
//! without MSAA.

#![allow(dead_code)]

use std::f32::consts::{PI, TAU};

use eframe::egui::{
    self, epaint::PathStroke, epaint::RectShape, Align2, Color32, CornerRadius, Mesh, Pos2, Rect,
    Sense, Shape, Stroke, StrokeKind, Vec2,
};

use super::theme::{self, lerp_color, rgba, white_a};

// ─────────────────────────────────────────────────────────────────────────────
// Math helpers
// ─────────────────────────────────────────────────────────────────────────────

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn feather_px(painter: &egui::Painter) -> f32 {
    1.0 / painter.pixels_per_point().max(0.5)
}

/// Premultiplied colour scaled by `f` (fade towards transparent).
#[inline]
fn fade(c: Color32, f: f32) -> Color32 {
    c.gamma_multiply(f.clamp(0.0, 1.0))
}

/// Radial falloff used by all glows: soft gaussian-like core with zero slope at the rim.
#[inline]
fn glow_falloff(t: f32) -> f32 {
    let x = (1.0 - t * t).max(0.0);
    x * x * x
}

// ─────────────────────────────────────────────────────────────────────────────
// Mesh builders
// ─────────────────────────────────────────────────────────────────────────────

/// Elliptical radial gradient glow: `color` at the centre fading to transparent at the rim.
fn radial_glow_mesh(center: Pos2, radii: Vec2, color: Color32, rotation: f32) -> Mesh {
    const RINGS: usize = 14;
    const SEGMENTS: usize = 72;
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(1 + RINGS * SEGMENTS);
    mesh.reserve_triangles(SEGMENTS * (1 + 2 * (RINGS - 1)));
    mesh.colored_vertex(center, color);
    let (sr, cr) = rotation.sin_cos();
    for ring in 1..=RINGS {
        // Denser rings near the rim where the curve flattens out.
        let t = (ring as f32 / RINGS as f32).powf(0.85);
        let c = fade(color, glow_falloff(t));
        for s in 0..SEGMENTS {
            let a = s as f32 / SEGMENTS as f32 * TAU;
            let (x, y) = (a.cos() * radii.x * t, a.sin() * radii.y * t);
            let p = center + Vec2::new(x * cr - y * sr, x * sr + y * cr);
            mesh.colored_vertex(p, c);
        }
    }
    let seg = SEGMENTS as u32;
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

/// Axis-aligned vertical gradient through arbitrary stops (`t` in 0..1 top→bottom).
fn vertical_gradient_rect_mesh(rect: Rect, stops: &[(f32, Color32)]) -> Mesh {
    let mut mesh = Mesh::default();
    for (i, &(t, c)) in stops.iter().enumerate() {
        let y = rect.top() + rect.height() * t.clamp(0.0, 1.0);
        mesh.colored_vertex(Pos2::new(rect.left(), y), c);
        mesh.colored_vertex(Pos2::new(rect.right(), y), c);
        if i > 0 {
            let b = (i as u32) * 2;
            mesh.add_triangle(b - 2, b - 1, b + 1);
            mesh.add_triangle(b - 2, b + 1, b);
        }
    }
    mesh
}

fn sample_stops(stops: &[(f32, Color32)], t: f32) -> Color32 {
    match stops {
        [] => Color32::TRANSPARENT,
        [only] => only.1,
        _ => {
            if t <= stops[0].0 {
                return stops[0].1;
            }
            for w in stops.windows(2) {
                let (t0, c0) = w[0];
                let (t1, c1) = w[1];
                if t <= t1 {
                    return lerp_color(c0, c1, (t - t0) / (t1 - t0).max(1e-6));
                }
            }
            stops[stops.len() - 1].1
        }
    }
}

/// Rounded-rectangle filled with an exact vertical gradient (horizontal scanline strips,
/// so arbitrary non-linear stops are reproduced exactly at every row vertex).
fn rounded_rect_vgradient_mesh(rect: Rect, radius: f32, stops: &[(f32, Color32)]) -> Mesh {
    let r = radius
        .min(rect.width() * 0.5)
        .min(rect.height() * 0.5)
        .max(0.0);
    let h = rect.height().max(1e-3);
    let mut ys: Vec<f32> = Vec::with_capacity(64);
    const ARC_STEPS: usize = 14;
    for i in 0..=ARC_STEPS {
        // Angle-based sampling → dense rows where the corner curvature is high.
        let a = i as f32 / ARC_STEPS as f32 * (PI * 0.5);
        let d = r * (1.0 - a.cos());
        ys.push(rect.top() + d);
        ys.push(rect.bottom() - d);
    }
    for &(t, _) in stops {
        ys.push(rect.top() + h * t.clamp(0.0, 1.0));
    }
    ys.sort_by(|a, b| a.total_cmp(b));
    ys.dedup_by(|a, b| (*a - *b).abs() < 0.25);

    let inset = |y: f32| -> f32 {
        let dy = if y < rect.top() + r {
            rect.top() + r - y
        } else if y > rect.bottom() - r {
            y - (rect.bottom() - r)
        } else {
            return 0.0;
        };
        r - (r * r - dy * dy).max(0.0).sqrt()
    };

    let mut mesh = Mesh::default();
    for (i, &y) in ys.iter().enumerate() {
        let dx = inset(y);
        let c = sample_stops(stops, (y - rect.top()) / h);
        mesh.colored_vertex(Pos2::new(rect.left() + dx, y), c);
        mesh.colored_vertex(Pos2::new(rect.right() - dx, y), c);
        if i > 0 {
            let b = (i as u32) * 2;
            mesh.add_triangle(b - 2, b - 1, b + 1);
            mesh.add_triangle(b - 2, b + 1, b);
        }
    }
    mesh
}

/// Convex polygon filled with a per-vertex colour function, plus an outer feather ring
/// (inner edge opaque → outer edge transparent) for crisp anti-aliasing.
/// The colour function should be affine in position for exact results (gradients are).
fn convex_gradient_mesh(points: &[Pos2], feather: f32, color_at: impl Fn(Pos2) -> Color32) -> Mesh {
    let n = points.len();
    let mut mesh = Mesh::default();
    if n < 3 {
        return mesh;
    }
    // Orientation (screen space, y down).
    let mut area = 0.0;
    for i in 0..n {
        let (a, b) = (points[i], points[(i + 1) % n]);
        area += a.x * b.y - b.x * a.y;
    }
    let sign = if area >= 0.0 { 1.0 } else { -1.0 };
    let edge_normal = |a: Pos2, b: Pos2| -> Vec2 {
        let d = (b - a).normalized();
        Vec2::new(d.y, -d.x) * sign // outward
    };
    let half = feather * 0.5;
    mesh.reserve_vertices(2 * n);
    mesh.reserve_triangles(3 * n);
    for i in 0..n {
        let prev = points[(i + n - 1) % n];
        let cur = points[i];
        let next = points[(i + 1) % n];
        let n0 = edge_normal(prev, cur);
        let n1 = edge_normal(cur, next);
        let mut nrm = n0 + n1;
        let len_sq = nrm.length_sq();
        nrm = if len_sq > 1e-6 {
            // Miter-scaled average normal.
            nrm * (2.0 / len_sq).min(4.0)
        } else {
            n0
        };
        let c = color_at(cur);
        mesh.colored_vertex(cur - nrm * half, c);
        mesh.colored_vertex(cur + nrm * half, Color32::TRANSPARENT);
    }
    let nn = n as u32;
    // Fill fan over inner vertices.
    for i in 1..(nn - 1) {
        mesh.add_triangle(0, 2 * i, 2 * (i + 1));
    }
    // Feather ring.
    for i in 0..nn {
        let j = (i + 1) % nn;
        let (ai, ao, bi, bo) = (2 * i, 2 * i + 1, 2 * j, 2 * j + 1);
        mesh.add_triangle(ai, ao, bo);
        mesh.add_triangle(ai, bo, bi);
    }
    mesh
}

/// Pill (stadium) outline polygon, clockwise in screen space.
fn pill_points(rect: Rect) -> Vec<Pos2> {
    let r = (rect.height() * 0.5).min(rect.width() * 0.5);
    let steps = ((r * 2.0).ceil() as usize).clamp(6, 24);
    let lc = Pos2::new(rect.left() + r, rect.center().y);
    let rc = Pos2::new(rect.right() - r, rect.center().y);
    let mut pts = Vec::with_capacity(2 * steps + 2);
    for i in 0..=steps {
        // Right cap: -90° → +90°.
        let a = -PI * 0.5 + PI * (i as f32 / steps as f32);
        pts.push(rc + Vec2::new(a.cos(), a.sin()) * r);
    }
    for i in 0..=steps {
        // Left cap: +90° → 270°.
        let a = PI * 0.5 + PI * (i as f32 / steps as f32);
        pts.push(lc + Vec2::new(a.cos(), a.sin()) * r);
    }
    pts
}

/// Rounded-rectangle outline polygon (used for strokes with gradient colour).
fn rounded_rect_points(rect: Rect, radius: f32) -> Vec<Pos2> {
    let r = radius
        .min(rect.width() * 0.5)
        .min(rect.height() * 0.5)
        .max(0.0);
    let steps = ((r * 0.6).ceil() as usize).clamp(4, 20);
    let corners = [
        (Pos2::new(rect.right() - r, rect.top() + r), -PI * 0.5),
        (Pos2::new(rect.right() - r, rect.bottom() - r), 0.0),
        (Pos2::new(rect.left() + r, rect.bottom() - r), PI * 0.5),
        (Pos2::new(rect.left() + r, rect.top() + r), PI),
    ];
    let mut pts = Vec::with_capacity(4 * (steps + 1));
    for (c, a0) in corners {
        for i in 0..=steps {
            let a = a0 + (PI * 0.5) * (i as f32 / steps as f32);
            pts.push(c + Vec2::new(a.cos(), a.sin()) * r);
        }
    }
    pts
}

// ─────────────────────────────────────────────────────────────────────────────
// Ambient background
// ─────────────────────────────────────────────────────────────────────────────

/// Deep obsidian canvas with three slowly drifting radial aurora glows
/// (indigo top-left, cyan behind the centred watch, violet bottom-right) and a soft vignette.
/// `health` in 0..1: below 0.5 the palette warms gently towards coral/amber.
pub fn draw_ambient_mesh_bg(painter: &egui::Painter, rect: Rect, time_s: f64, health: f32) {
    let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));

    // Base canvas: subtle vertical lift so the top never looks flat.
    painter.add(Shape::mesh(vertical_gradient_rect_mesh(
        rect,
        &[
            (0.0, theme::BG_OBSIDIAN_LIFT),
            (0.55, theme::BG_OBSIDIAN),
            (1.0, Color32::from_rgb(5, 6, 10)),
        ],
    )));

    // Wrap time to keep f32 precision over long sessions (periods are all ≪ 10 000 s).
    let t = (time_s % 10_000.0) as f32;
    let warm = ((0.5 - health) / 0.5).clamp(0.0, 1.0);
    let warm = smoothstep(0.0, 1.0, warm);
    let w = rect.width();
    let h = rect.height();
    let span = w.max(h);
    let at = |fx: f32, fy: f32| Pos2::new(rect.left() + w * fx, rect.top() + h * fy);

    // 1) Soft indigo — top-left.
    let c1 = lerp_color(theme::ACCENT_INDIGO, theme::ACCENT_CORAL, warm * 0.75);
    let p1 = at(
        0.16 + 0.05 * (t * 0.071).sin(),
        0.10 + 0.05 * (t * 0.053 + 1.3).cos(),
    );
    painter.add(Shape::mesh(radial_glow_mesh(
        p1,
        Vec2::new(span * 0.58, span * 0.46),
        fade(c1, 0.20),
        0.35 + 0.10 * (t * 0.031).sin(),
    )));

    // 2) Soft cyan — behind the centred watch, gentle breathing.
    let c2 = lerp_color(theme::ACCENT_CYAN, theme::ACCENT_AMBER, warm * 0.65);
    let breathe = 1.0 + 0.045 * (t * 0.42).sin();
    let p2 = at(
        0.50 + 0.012 * (t * 0.09).sin(),
        0.50 + 0.012 * (t * 0.07 + 0.6).cos(),
    );
    let r2 = w.min(h) * 0.52 * breathe;
    painter.add(Shape::mesh(radial_glow_mesh(
        p2,
        Vec2::new(r2 * 1.12, r2),
        fade(c2, 0.115 + 0.015 * (t * 0.42).sin()),
        0.0,
    )));

    // 3) Subtle violet — bottom-right.
    let c3 = lerp_color(theme::ACCENT_VIOLET, theme::ACCENT_CORAL, warm * 0.85);
    let p3 = at(
        0.86 + 0.04 * (t * 0.061 + 2.1).cos(),
        0.90 + 0.04 * (t * 0.047).sin(),
    );
    painter.add(Shape::mesh(radial_glow_mesh(
        p3,
        Vec2::new(span * 0.50, span * 0.40),
        fade(c3, 0.15),
        -0.4 + 0.12 * (t * 0.027).cos(),
    )));

    // Critical state: faint coral wash from the bottom edge.
    if warm > 0.01 {
        painter.add(Shape::mesh(radial_glow_mesh(
            at(0.5, 1.08),
            Vec2::new(w * 0.75, h * 0.45),
            fade(theme::ACCENT_CORAL, 0.10 * warm),
            0.0,
        )));
    }

    // Vignette: transparent centre → darker corners (inverse radial mesh).
    let center = rect.center();
    let radii = Vec2::new(w * 0.75, h * 0.75);
    const SEG: usize = 64;
    let stops: [(f32, f32); 5] = [
        (0.0, 0.0),
        (0.55, 0.0),
        (0.8, 0.22),
        (1.0, 0.45),
        (1.6, 0.65),
    ];
    let mut vig = Mesh::default();
    vig.colored_vertex(center, Color32::TRANSPARENT);
    for &(rf, a) in &stops[1..] {
        let c = theme::black_a((a * 255.0) as u8);
        for s in 0..SEG {
            let ang = s as f32 / SEG as f32 * TAU;
            vig.colored_vertex(
                center + Vec2::new(ang.cos() * radii.x * rf, ang.sin() * radii.y * rf),
                c,
            );
        }
    }
    let seg = SEG as u32;
    for s in 0..seg {
        vig.add_triangle(0, 1 + s, 1 + (s + 1) % seg);
    }
    for ring in 0..(stops.len() as u32 - 2) {
        let a0 = 1 + ring * seg;
        let b0 = a0 + seg;
        for s in 0..seg {
            let s1 = (s + 1) % seg;
            vig.add_triangle(a0 + s, b0 + s, b0 + s1);
            vig.add_triangle(a0 + s, b0 + s1, a0 + s1);
        }
    }
    painter.add(Shape::mesh(vig));
}

// ─────────────────────────────────────────────────────────────────────────────
// Frosted glass surface
// ─────────────────────────────────────────────────────────────────────────────

/// Floating frosted-glass card: layered soft drop shadows, translucent dark glass fill,
/// inner top sheen, 1px hairline border and a top-edge specular highlight that fades
/// smoothly down the sides. `fill_alpha` ≈ 200 for cards/docks, 235+ for popups.
pub fn draw_glass_surface(painter: &egui::Painter, rect: Rect, radius: f32, fill_alpha: u8) {
    let radius = radius
        .max(0.0)
        .min(rect.width() * 0.5)
        .min(rect.height() * 0.5);
    let cr = CornerRadius::same(radius.round().clamp(0.0, 255.0) as u8);

    // 1) Layered ambient + key shadows (blurred rect shapes are GPU-cheap SDF-like meshes).
    for &(dy, spread, blur, alpha) in &[
        (1.0_f32, 0.0_f32, 3.0_f32, 70_u8),
        (8.0, 2.0, 22.0, 64),
        (22.0, 6.0, 54.0, 56),
    ] {
        let srect = rect.translate(Vec2::new(0.0, dy)).expand(spread);
        painter.add(RectShape::filled(srect, cr, theme::black_a(alpha)).with_blur_width(blur));
    }

    // 2) Glass body.
    let [gr, gg, gb] = theme::GLASS_RGB;
    painter.rect_filled(rect, cr, rgba(gr, gg, gb, fill_alpha));

    // 3) Inner frosted sheen: faint white at the top fading out by ~45% height,
    //    plus a whisper of darkening at the bottom for depth.
    let sheen_a = (fill_alpha as f32 / 255.0 * 12.0) as u8;
    painter.add(Shape::mesh(rounded_rect_vgradient_mesh(
        rect.shrink(0.5),
        (radius - 0.5).max(0.0),
        &[
            (0.0, white_a(sheen_a.saturating_add(4))),
            (0.12, white_a(sheen_a)),
            (0.45, Color32::TRANSPARENT),
            (0.85, Color32::TRANSPARENT),
            (1.0, theme::black_a(18)),
        ],
    )));

    // 4) Hairline border.
    painter.rect_stroke(
        rect,
        cr,
        Stroke::new(1.0_f32, theme::HAIRLINE),
        StrokeKind::Inside,
    );

    // 5) Specular top-edge highlight: rgba(255,255,255,0.16) on the top edge, fading
    //    smoothly down the side edges and slightly towards the far corners.
    let inner = rect.shrink(0.75);
    let r_in = (radius - 0.75).max(0.0);
    let fade_h = (r_in * 1.6).max(10.0).min(rect.height() * 0.6);
    let pts_all = rounded_rect_points(inner, r_in);
    // Keep only the upper portion of the outline as an open path (left side → top → right side).
    let cut_y = inner.top() + fade_h;
    let n = pts_all.len();
    // Points are ordered: TR corner, BR, BL, TL. Rotate so we start on the left side going up.
    let start = 3 * (n / 4); // beginning of TL corner
    let mut path: Vec<Pos2> = Vec::with_capacity(n / 2 + 4);
    path.push(Pos2::new(inner.left(), cut_y.max(inner.top() + r_in)));
    for k in 0..(n / 4) * 2 {
        path.push(pts_all[(start + k) % n]); // TL corner then TR corner
    }
    path.push(Pos2::new(inner.right(), cut_y.max(inner.top() + r_in)));
    let top = inner.top();
    let (lx, rx) = (inner.left(), inner.right());
    let width = (rx - lx).max(1.0);
    let spec = PathStroke::new_uv(1.0_f32, move |_bounds: Rect, p: Pos2| {
        let vy = 1.0 - smoothstep(top, top + fade_h, p.y);
        let u = ((p.x - lx) / width - 0.5).abs() * 2.0; // 0 centre → 1 edges
        let hx = 1.0 - 0.45 * smoothstep(0.35, 1.0, u);
        let a = (41.0 * vy * hx) as u8;
        white_a(a)
    });
    painter.add(Shape::line(path, spec));
}

// ─────────────────────────────────────────────────────────────────────────────
// Frametime spline
// ─────────────────────────────────────────────────────────────────────────────

/// Uniform Catmull-Rom interpolation between p1 and p2.
#[inline]
fn catmull_rom(p0: Pos2, p1: Pos2, p2: Pos2, p3: Pos2, t: f32) -> Pos2 {
    let t2 = t * t;
    let t3 = t2 * t;
    let f = |a: f32, b: f32, c: f32, d: f32| {
        0.5 * ((2.0 * b)
            + (-a + c) * t
            + (2.0 * a - 5.0 * b + 4.0 * c - d) * t2
            + (-a + 3.0 * b - 3.0 * c + d) * t3)
    };
    Pos2::new(f(p0.x, p1.x, p2.x, p3.x), f(p0.y, p1.y, p2.y, p3.y))
}

/// Smooth Catmull-Rom frametime curve with a vertical gradient fill, glowing AA stroke,
/// a 60 FPS budget hairline and an active dot on the newest sample. Segments above the
/// budget smoothly shift from blue/cyan to coral.
pub fn draw_smooth_frametime_curve(
    painter: &egui::Painter,
    rect: Rect,
    frame_ms_samples: &[f32],
    budget_ms: f32,
) {
    let painter = painter.with_clip_rect(rect.expand(8.0).intersect(painter.clip_rect()));
    let budget_ms = if budget_ms.is_finite() && budget_ms > 0.0 {
        budget_ms
    } else {
        16.67
    };
    let samples: Vec<f32> = frame_ms_samples
        .iter()
        .map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 })
        .collect();

    let max_sample = samples.iter().copied().fold(0.0_f32, f32::max);
    let y_max = (budget_ms * 1.6).max(max_sample * 1.12);
    let plot = rect.shrink2(Vec2::new(1.0, 3.0));
    let map_y = |ms: f32| plot.bottom() - (ms / y_max).clamp(0.0, 1.0) * plot.height();
    let budget_y = map_y(budget_ms);

    // Budget hairline + tiny label.
    painter.hline(rect.x_range(), budget_y, Stroke::new(1.0_f32, white_a(26)));
    painter.text(
        Pos2::new(rect.right() - 2.0, budget_y - 2.0),
        Align2::RIGHT_BOTTOM,
        format!("{budget_ms:.1} ms"),
        theme::font_medium(9.5),
        theme::TEXT_TERTIARY,
    );

    if samples.is_empty() {
        return;
    }

    // Control points.
    let n = samples.len();
    let dx = if n > 1 {
        plot.width() / (n - 1) as f32
    } else {
        0.0
    };
    let ctrl: Vec<Pos2> = samples
        .iter()
        .enumerate()
        .map(|(i, &ms)| {
            let x = if n > 1 {
                plot.left() + dx * i as f32
            } else {
                plot.right()
            };
            Pos2::new(x, map_y(ms))
        })
        .collect();

    // Tessellate the spline.
    let mut curve: Vec<Pos2> = Vec::with_capacity(n * 8);
    if n == 1 {
        curve.push(ctrl[0]);
    } else {
        let sub = if dx > 12.0 {
            10
        } else if dx > 4.0 {
            6
        } else {
            2
        };
        for i in 0..(n - 1) {
            let p0 = ctrl[i.saturating_sub(1)];
            let p1 = ctrl[i];
            let p2 = ctrl[i + 1];
            let p3 = ctrl[(i + 2).min(n - 1)];
            for s in 0..sub {
                let mut p = catmull_rom(p0, p1, p2, p3, s as f32 / sub as f32);
                p.y = p.y.clamp(plot.top(), plot.bottom()); // no overshoot outside the plot
                curve.push(p);
            }
        }
        curve.push(ctrl[n - 1]);
    }

    let col_lo = theme::ACCENT_BLUE;
    let col_hi = theme::ACCENT_CYAN;
    let col_over = theme::ACCENT_CORAL;
    let (l, w) = (plot.left(), plot.width().max(1.0));
    let color_at = move |p: Pos2| -> Color32 {
        let base = lerp_color(col_lo, col_hi, (p.x - l) / w);
        lerp_color(
            base,
            col_over,
            smoothstep(budget_y + 2.0, budget_y - 3.0, p.y),
        )
    };

    // Gradient fill under the curve (column strips: curve colour → transparent floor).
    if curve.len() >= 2 {
        let mut fill = Mesh::default();
        fill.reserve_vertices(curve.len() * 3);
        for (i, &p) in curve.iter().enumerate() {
            let c = color_at(p);
            let mid = Pos2::new(p.x, p.y + (plot.bottom() - p.y) * 0.45);
            fill.colored_vertex(p, fade(c, 0.30));
            fill.colored_vertex(mid, fade(c, 0.10));
            fill.colored_vertex(Pos2::new(p.x, plot.bottom()), Color32::TRANSPARENT);
            if i > 0 {
                let b = (i as u32) * 3;
                let a = b - 3;
                fill.add_triangle(a, b, b + 1);
                fill.add_triangle(a, b + 1, a + 1);
                fill.add_triangle(a + 1, b + 1, b + 2);
                fill.add_triangle(a + 1, b + 2, a + 2);
            }
        }
        painter.add(Shape::mesh(fill));

        // Glow passes + crisp core stroke.
        for &(width, alpha) in &[(7.0_f32, 0.07_f32), (3.6, 0.16)] {
            let ca = color_at;
            painter.add(Shape::line(
                curve.clone(),
                PathStroke::new_uv(width, move |_r: Rect, p: Pos2| fade(ca(p), alpha)),
            ));
        }
        let ca = color_at;
        painter.add(Shape::line(
            curve.clone(),
            PathStroke::new_uv(1.6_f32, move |_r: Rect, p: Pos2| ca(p)),
        ));
    }

    // Active dot on the newest sample.
    let last = *curve.last().unwrap_or(&ctrl[n - 1]);
    let dot_c = color_at(last);
    painter.circle_filled(last, 8.0, fade(dot_c, 0.14));
    painter.circle_filled(last, 5.0, fade(dot_c, 0.28));
    painter.circle(
        last,
        3.0,
        dot_c,
        Stroke::new(
            1.25_f32,
            Color32::from_rgba_premultiplied(235, 240, 250, 235),
        ),
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Gradient progress bar
// ─────────────────────────────────────────────────────────────────────────────

/// Paints a pill-rounded horizontal gradient bar (track + fill) into `rect`.
pub fn paint_gradient_pill(
    painter: &egui::Painter,
    rect: Rect,
    frac: f32,
    col_start: Color32,
    col_end: Color32,
) {
    let feather = feather_px(painter);
    let frac = if frac.is_finite() {
        frac.clamp(0.0, 1.0)
    } else {
        0.0
    };
    // Track.
    painter.rect_filled(rect, CornerRadius::same(RADIUS_PILL_U8), white_a(14));
    if frac <= 0.0 {
        return;
    }
    // Keep a minimum visible nub so tiny values still read as "something".
    let fill_w = (rect.width() * frac).max(rect.height().min(rect.width()));
    let fill = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
    let (x0, x1) = (fill.left(), fill.right().max(fill.left() + 1.0));
    // Soft glow under the fill.
    painter.add(
        RectShape::filled(
            fill.expand2(Vec2::new(0.0, 1.0)),
            CornerRadius::same(RADIUS_PILL_U8),
            fade(col_end, 0.22),
        )
        .with_blur_width(6.0),
    );
    painter.add(Shape::mesh(convex_gradient_mesh(
        &pill_points(fill),
        feather,
        move |p| lerp_color(col_start, col_end, (p.x - x0) / (x1 - x0)),
    )));
    // Tiny specular line on top of the fill for a glassy finish.
    if fill.width() > fill.height() * 2.0 {
        let r = fill.height() * 0.5;
        painter.line_segment(
            [
                Pos2::new(fill.left() + r, fill.top() + 0.75),
                Pos2::new(fill.right() - r, fill.top() + 0.75),
            ],
            Stroke::new(0.75_f32, white_a(40)),
        );
    }
}

const RADIUS_PILL_U8: u8 = 255;

/// Label (left) + value (right) + slim pill gradient bar beneath.
pub fn draw_slim_gradient_bar(
    ui: &mut egui::Ui,
    label: &str,
    value_text: &str,
    frac: f32,
    col_start: Color32,
    col_end: Color32,
) {
    let width = ui.available_width().max(40.0);
    let bar_h = 6.0;
    let text_h = 15.0;
    let gap = 5.0;
    let (rect, _resp) =
        ui.allocate_exact_size(Vec2::new(width, text_h + gap + bar_h), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter_at(rect.expand(8.0));
    painter.text(
        Pos2::new(rect.left(), rect.top() + text_h * 0.5),
        Align2::LEFT_CENTER,
        label,
        theme::font_regular(theme::TEXT_SIZE_SMALL + 0.5),
        theme::TEXT_SECONDARY,
    );
    painter.text(
        Pos2::new(rect.right(), rect.top() + text_h * 0.5),
        Align2::RIGHT_CENTER,
        value_text,
        theme::font_mono(theme::TEXT_SIZE_MONO),
        theme::TEXT_PRIMARY,
    );
    let bar = Rect::from_min_size(
        Pos2::new(rect.left(), rect.bottom() - bar_h),
        Vec2::new(width, bar_h),
    );
    paint_gradient_pill(&painter, bar, frac, col_start, col_end);
}

// ─────────────────────────────────────────────────────────────────────────────
// Vector icons
// ─────────────────────────────────────────────────────────────────────────────

/// Hand-drawn vector icon set (no font glyphs / emoji).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Play,
    Pause,
    StepForward,
    NextScene,
    Cube3D,
    Wifi,
    Bluetooth,
    Bolt,
    Reload,
    Camera,
    Sliders,
    Terminal,
    ChevronUp,
    ChevronDown,
    Layers,
    Plus,
    Power,
    FolderOpen,
}

impl Icon {
    pub const ALL: [Icon; 18] = [
        Icon::Play,
        Icon::Pause,
        Icon::StepForward,
        Icon::NextScene,
        Icon::Cube3D,
        Icon::Wifi,
        Icon::Bluetooth,
        Icon::Bolt,
        Icon::Reload,
        Icon::Camera,
        Icon::Sliders,
        Icon::Terminal,
        Icon::ChevronUp,
        Icon::ChevronDown,
        Icon::Layers,
        Icon::Plus,
        Icon::Power,
        Icon::FolderOpen,
    ];

    /// Human-readable name (handy for tooltips / accessibility labels).
    pub fn label(self) -> &'static str {
        match self {
            Icon::Play => "Play",
            Icon::Pause => "Pause",
            Icon::StepForward => "Step",
            Icon::NextScene => "Next scene",
            Icon::Cube3D => "3D IMU",
            Icon::Wifi => "Wi-Fi",
            Icon::Bluetooth => "Bluetooth",
            Icon::Bolt => "QSPI clock",
            Icon::Reload => "Reload",
            Icon::Camera => "Snapshot",
            Icon::Sliders => "Options",
            Icon::Terminal => "Console",
            Icon::ChevronUp => "Collapse",
            Icon::ChevronDown => "Expand",
            Icon::Layers => "Devices",
            Icon::Plus => "Add device",
            Icon::Power => "Power",
            Icon::FolderOpen => "Load .wasm",
        }
    }
}

/// Icon drawing context: maps unit coordinates (−0.5..0.5) into the icon box.
struct Pen<'a> {
    painter: &'a egui::Painter,
    c: Pos2,
    s: f32,
    color: Color32,
    sw: f32,
    feather: f32,
}

impl Pen<'_> {
    #[inline]
    fn p(&self, x: f32, y: f32) -> Pos2 {
        self.c + Vec2::new(x, y) * self.s
    }

    fn stroke(&self) -> Stroke {
        Stroke::new(self.sw, self.color)
    }

    /// Open polyline with round caps and round-ish joins.
    fn polyline(&self, pts: &[(f32, f32)]) {
        let v: Vec<Pos2> = pts.iter().map(|&(x, y)| self.p(x, y)).collect();
        self.round_caps(&v);
        self.painter.add(Shape::line(v, self.stroke()));
    }

    fn round_caps(&self, v: &[Pos2]) {
        let r = self.sw * 0.5;
        if let (Some(a), Some(b)) = (v.first(), v.last()) {
            self.painter.circle_filled(*a, r, self.color);
            self.painter.circle_filled(*b, r, self.color);
        }
        // Round joins on sharp corners.
        if v.len() > 2 {
            for p in &v[1..v.len() - 1] {
                self.painter.circle_filled(*p, r, self.color);
            }
        }
    }

    fn closed(&self, pts: &[(f32, f32)]) {
        let v: Vec<Pos2> = pts.iter().map(|&(x, y)| self.p(x, y)).collect();
        for p in &v {
            self.painter.circle_filled(*p, self.sw * 0.5, self.color);
        }
        self.painter.add(Shape::closed_line(v, self.stroke()));
    }

    /// Filled convex polygon with rounded corners (corner radius in unit coords).
    fn fill_rounded_convex(&self, pts: &[(f32, f32)], corner: f32) {
        let v: Vec<Pos2> = pts.iter().map(|&(x, y)| self.p(x, y)).collect();
        let rounded = round_polygon(&v, corner * self.s);
        let col = self.color;
        self.painter.add(Shape::mesh(convex_gradient_mesh(
            &rounded,
            self.feather,
            move |_| col,
        )));
    }

    fn rounded_rect_fill(&self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) {
        let rect = Rect::from_min_max(self.p(x0, y0), self.p(x1, y1));
        let pts = rounded_rect_points(rect, r * self.s);
        let col = self.color;
        self.painter.add(Shape::mesh(convex_gradient_mesh(
            &pts,
            self.feather,
            move |_| col,
        )));
    }

    fn rounded_rect_stroke(&self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) {
        let rect = Rect::from_min_max(self.p(x0, y0), self.p(x1, y1));
        let pts = rounded_rect_points(rect, r * self.s);
        self.painter.add(Shape::closed_line(pts, self.stroke()));
    }

    fn arc(&self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) -> Vec<Pos2> {
        let steps = ((r * self.s * (a1 - a0).abs() / 2.0).ceil() as usize).clamp(8, 48);
        let v: Vec<Pos2> = (0..=steps)
            .map(|i| {
                let a = a0 + (a1 - a0) * (i as f32 / steps as f32);
                self.p(cx + a.cos() * r, cy + a.sin() * r)
            })
            .collect();
        let r_cap = self.sw * 0.5;
        self.painter.circle_filled(v[0], r_cap, self.color);
        self.painter
            .circle_filled(v[v.len() - 1], r_cap, self.color);
        self.painter.add(Shape::line(v.clone(), self.stroke()));
        v
    }

    fn dot(&self, x: f32, y: f32, r: f32) {
        self.painter
            .circle_filled(self.p(x, y), r * self.s, self.color);
    }

    fn ring(&self, x: f32, y: f32, r: f32) {
        self.painter
            .circle_stroke(self.p(x, y), r * self.s, self.stroke());
    }
}

/// Replace each polygon corner with a small circular arc (input must be convex).
fn round_polygon(pts: &[Pos2], radius: f32) -> Vec<Pos2> {
    let n = pts.len();
    if radius <= 0.01 || n < 3 {
        return pts.to_vec();
    }
    let mut out = Vec::with_capacity(n * 7);
    for i in 0..n {
        let prev = pts[(i + n - 1) % n];
        let cur = pts[i];
        let next = pts[(i + 1) % n];
        let d0 = (prev - cur).normalized();
        let d1 = (next - cur).normalized();
        let cos_t = d0.dot(d1).clamp(-0.999, 0.999);
        let half = cos_t.acos() * 0.5;
        let max_len = (prev - cur).length().min((next - cur).length()) * 0.45;
        let dist = (radius / half.tan()).min(max_len);
        let r = dist * half.tan();
        let a = cur + d0 * dist;
        let b = cur + d1 * dist;
        let bis = (d0 + d1).normalized();
        let center = cur + bis * (dist * dist + r * r).sqrt();
        let a0 = (a - center).angle();
        let mut a1 = (b - center).angle();
        // Take the short way round.
        let mut delta = a1 - a0;
        while delta > PI {
            delta -= TAU;
        }
        while delta < -PI {
            delta += TAU;
        }
        a1 = a0 + delta;
        const STEPS: usize = 6;
        for k in 0..=STEPS {
            let ang = a0 + (a1 - a0) * (k as f32 / STEPS as f32);
            out.push(center + Vec2::angled(ang) * r);
        }
    }
    out
}

/// Draws a crisp anti-aliased vector icon centred on `center` within a `size`×`size` box.
pub fn draw_icon(painter: &egui::Painter, center: Pos2, size: f32, icon: Icon, color: Color32) {
    let size = size.max(6.0);
    let feather = feather_px(painter);
    let pen = Pen {
        painter,
        c: center,
        s: size,
        color,
        sw: (size * 0.085).clamp(1.25, 3.0),
        feather,
    };

    match icon {
        Icon::Play => {
            // Optically centred (centroid shifted right).
            pen.fill_rounded_convex(&[(-0.24, -0.36), (0.38, 0.0), (-0.24, 0.36)], 0.07);
        }
        Icon::Pause => {
            pen.rounded_rect_fill(-0.27, -0.34, -0.08, 0.34, 0.06);
            pen.rounded_rect_fill(0.08, -0.34, 0.27, 0.34, 0.06);
        }
        Icon::StepForward => {
            pen.fill_rounded_convex(&[(-0.32, -0.30), (0.16, 0.0), (-0.32, 0.30)], 0.06);
            pen.rounded_rect_fill(0.22, -0.31, 0.35, 0.31, 0.05);
        }
        Icon::NextScene => {
            // Double chevron "»" with a soft leading bar.
            pen.polyline(&[(-0.32, -0.26), (-0.08, 0.0), (-0.32, 0.26)]);
            pen.polyline(&[(-0.04, -0.26), (0.20, 0.0), (-0.04, 0.26)]);
            pen.polyline(&[(0.34, -0.26), (0.34, 0.26)]);
        }
        Icon::Cube3D => {
            let top = (0.0, -0.40);
            let ur = (0.35, -0.20);
            let lr = (0.35, 0.20);
            let bot = (0.0, 0.40);
            let ll = (-0.35, 0.20);
            let ul = (-0.35, -0.20);
            let mid = (0.0, 0.0);
            // Lit top face.
            let face = Pen {
                color: fade(color, 0.28),
                ..Pen { ..pen_clone(&pen) }
            };
            face.fill_rounded_convex(&[top, ur, mid, ul], 0.0);
            pen.closed(&[top, ur, lr, bot, ll, ul]);
            pen.polyline(&[ul, mid, ur]);
            pen.polyline(&[mid, bot]);
        }
        Icon::Wifi => {
            let (cx, cy) = (0.0, 0.30);
            let a0 = -PI * 0.5 - 0.80;
            let a1 = -PI * 0.5 + 0.80;
            pen.arc(cx, cy, 0.62, a0, a1);
            pen.arc(cx, cy, 0.41, a0, a1);
            pen.arc(cx, cy, 0.20, a0, a1);
            pen.dot(cx, cy, 0.065);
        }
        Icon::Bluetooth => {
            pen.polyline(&[
                (-0.22, -0.18),
                (0.20, 0.20),
                (0.0, 0.40),
                (0.0, -0.40),
                (0.20, -0.20),
                (-0.22, 0.18),
            ]);
        }
        Icon::Bolt => {
            let raw = [
                (0.08, -0.46),
                (-0.28, 0.06),
                (-0.02, 0.06),
                (-0.08, 0.46),
                (0.28, -0.06),
                (0.02, -0.06),
            ];
            let v: Vec<Pos2> = raw.iter().map(|&(x, y)| pen.p(x, y)).collect();
            // Non-convex: explicit triangulation + thin AA outline in the same colour.
            let mut mesh = Mesh::default();
            for &p in &v {
                mesh.colored_vertex(p, color);
            }
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 5);
            mesh.add_triangle(2, 3, 4);
            mesh.add_triangle(2, 4, 5);
            painter.add(Shape::mesh(mesh));
            painter.add(Shape::closed_line(v, Stroke::new(feather * 1.2, color)));
        }
        Icon::Reload => {
            let r = 0.31;
            let a0 = -PI * 0.5 + 0.55;
            let a1 = a0 + TAU * 0.80;
            let v = pen.arc(0.0, 0.0, r, a0, a1);
            // Arrow head at the end, aligned with the tangent.
            let end = v[v.len() - 1];
            let tangent = Vec2::angled(a1 + PI * 0.5);
            let normal = Vec2::angled(a1);
            let hs = size * 0.17;
            let tip = end + tangent * hs * 0.9;
            let b1 = end + normal * hs * 0.75 - tangent * hs * 0.2;
            let b2 = end - normal * hs * 0.75 - tangent * hs * 0.2;
            let tri = round_polygon(&[tip, b1, b2], size * 0.03);
            painter.add(Shape::mesh(convex_gradient_mesh(
                &tri,
                feather,
                move |_| color,
            )));
        }
        Icon::Camera => {
            pen.rounded_rect_stroke(-0.42, -0.22, 0.42, 0.34, 0.10);
            pen.polyline(&[(-0.17, -0.22), (-0.10, -0.34), (0.10, -0.34), (0.17, -0.22)]);
            pen.ring(0.0, 0.06, 0.15);
            pen.dot(0.29, -0.10, 0.04);
        }
        Icon::Sliders => {
            let rows = [(-0.27, -0.14), (0.0, 0.16), (0.27, -0.04)];
            for (y, kx) in rows {
                pen.polyline(&[(-0.40, y), (0.40, y)]);
                pen.dot(kx, y, 0.105);
            }
        }
        Icon::Terminal => {
            pen.rounded_rect_stroke(-0.42, -0.34, 0.42, 0.34, 0.10);
            pen.polyline(&[(-0.22, -0.11), (-0.07, 0.02), (-0.22, 0.15)]);
            pen.polyline(&[(0.02, 0.15), (0.22, 0.15)]);
        }
        Icon::ChevronUp => {
            pen.polyline(&[(-0.26, 0.13), (0.0, -0.13), (0.26, 0.13)]);
        }
        Icon::ChevronDown => {
            pen.polyline(&[(-0.26, -0.13), (0.0, 0.13), (0.26, -0.13)]);
        }
        Icon::Layers => {
            pen.polyline(&[
                (0.0, -0.36),
                (0.38, -0.16),
                (0.0, 0.04),
                (-0.38, -0.16),
                (0.0, -0.36),
            ]);
            pen.polyline(&[(-0.38, 0.04), (0.0, 0.24), (0.38, 0.04)]);
            pen.polyline(&[(-0.38, 0.22), (0.0, 0.40), (0.38, 0.22)]);
        }
        Icon::Plus => {
            pen.polyline(&[(-0.32, 0.0), (0.32, 0.0)]);
            pen.polyline(&[(0.0, -0.32), (0.0, 0.32)]);
        }
        Icon::Power => {
            pen.polyline(&[(0.0, -0.38), (0.0, -0.04)]);
            pen.arc(0.0, 0.04, 0.32, -0.95, PI + 0.95);
        }
        Icon::FolderOpen => {
            pen.polyline(&[
                (-0.40, -0.28),
                (-0.10, -0.28),
                (0.0, -0.16),
                (0.40, -0.16),
                (0.40, 0.32),
                (-0.40, 0.32),
                (-0.40, -0.28),
            ]);
            pen.polyline(&[(-0.40, -0.02), (0.40, -0.02)]);
        }
    }
}

fn pen_clone<'a>(p: &Pen<'a>) -> Pen<'a> {
    Pen {
        painter: p.painter,
        c: p.c,
        s: p.s,
        color: p.color,
        sw: p.sw,
        feather: p.feather,
    }
}

/// Convenience: allocate a square icon button, paint hover/active glass states and the icon.
/// Returns the `Response` (check `.clicked()`); tooltips are left to the caller.
pub fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    size: f32,
    active: bool,
    accent: Color32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui.ctx().animate_bool_with_time(
            resp.id.with("hover"),
            resp.hovered(),
            theme::ANIM_FAST_S,
        );
        let painter = ui.painter();
        let cr = CornerRadius::same((size * 0.32).round().clamp(0.0, 255.0) as u8);
        if active {
            painter.rect_filled(rect, cr, fade(accent, 0.16));
        }
        if hover > 0.0 {
            painter.rect_filled(rect, cr, white_a((hover * 16.0) as u8));
            painter.rect_stroke(
                rect,
                cr,
                Stroke::new(1.0_f32, white_a((hover * 22.0) as u8)),
                StrokeKind::Inside,
            );
        }
        let base = if active {
            accent
        } else {
            theme::TEXT_SECONDARY
        };
        let col = lerp_color(
            base,
            Color32::WHITE,
            hover * if active { 0.25 } else { 0.85 },
        );
        let press = if resp.is_pointer_button_down_on() {
            0.94
        } else {
            1.0
        };
        draw_icon(painter, rect.center(), size * 0.52 * press, icon, col);
    }
    resp
}
