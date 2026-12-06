//! Design system for the espemu desktop GUI: typography, colour tokens and the global `egui` style.
//!
//! Visual language: deep obsidian canvas (`#07080D`), translucent frosted-glass surfaces,
//! 1px white hairlines, generous rounding and a restrained set of modern AI-app accents.
//!
//! Usage:
//! ```ignore
//! ui::theme::configure_modern_style(&cc.egui_ctx); // once, at app creation
//! painter.text(pos, Align2::LEFT_TOP, "59.8", theme::font_semibold(22.0), theme::TEXT_PRIMARY);
//! ```

#![allow(dead_code)]

use std::sync::Arc;

use eframe::egui::{
    self, style::HandleShape, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    Margin, Shadow, Stroke, TextStyle, Vec2,
};

// ─────────────────────────────────────────────────────────────────────────────
// Colour helpers (all colours are egui-native premultiplied gamma-space `Color32`)
// ─────────────────────────────────────────────────────────────────────────────

/// `const` translucent colour from *unmultiplied* sRGB + alpha.
pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    let pr = ((r as u16 * a as u16 + 127) / 255) as u8;
    let pg = ((g as u16 * a as u16 + 127) / 255) as u8;
    let pb = ((b as u16 * a as u16 + 127) / 255) as u8;
    Color32::from_rgba_premultiplied(pr, pg, pb, a)
}

/// `const` translucent white (hairlines, glass sheens).
pub const fn white_a(a: u8) -> Color32 {
    Color32::from_rgba_premultiplied(a, a, a, a)
}

/// `const` translucent black (shadows, scrims).
pub const fn black_a(a: u8) -> Color32 {
    Color32::from_rgba_premultiplied(0, 0, 0, a)
}

/// Replace the alpha of a colour (treats the input's RGB as unmultiplied).
pub fn with_alpha(c: Color32, a: u8) -> Color32 {
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// Linear interpolation of two premultiplied colours (correct for translucent colours too).
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t + 0.5) as u8;
    Color32::from_rgba_premultiplied(
        l(a.r(), b.r()),
        l(a.g(), b.g()),
        l(a.b(), b.b()),
        l(a.a(), b.a()),
    )
}

/// Semantic health colour: `1.0` = healthy (mint) → `0.5` (amber) → `0.0` = critical (coral).
pub fn health_color(health: f32) -> Color32 {
    let h = health.clamp(0.0, 1.0);
    if h >= 0.5 {
        lerp_color(ACCENT_AMBER, ACCENT_MINT, (h - 0.5) * 2.0)
    } else {
        lerp_color(ACCENT_CORAL, ACCENT_AMBER, h * 2.0)
    }
}

/// FPS → semantic colour (≥ 58 mint, ~45 amber, ≤ 30 coral).
pub fn fps_color(fps: f32) -> Color32 {
    health_color(((fps - 30.0) / 28.0).clamp(0.0, 1.0))
}

/// Frame time (ms) vs budget (ms) → semantic colour.
pub fn frametime_color(frame_ms: f32, budget_ms: f32) -> Color32 {
    let over = (frame_ms / budget_ms.max(0.001) - 1.0).max(0.0);
    health_color(1.0 - (over * 2.0).clamp(0.0, 1.0))
}

// ─────────────────────────────────────────────────────────────────────────────
// Design tokens
// ─────────────────────────────────────────────────────────────────────────────

// Canvas
/// Deep obsidian canvas `#07080D`.
pub const BG_OBSIDIAN: Color32 = Color32::from_rgb(7, 8, 13);
/// Slightly lifted canvas tone for gradients (top of window).
pub const BG_OBSIDIAN_LIFT: Color32 = Color32::from_rgb(11, 12, 20);
/// Sunken wells: text edits, plot backgrounds, consoles.
pub const BG_WELL: Color32 = Color32::from_rgb(9, 10, 16);
/// Opaque fallback for floating panels.
pub const BG_ELEVATED: Color32 = Color32::from_rgb(16, 18, 27);

// Glass
/// Frosted dark-glass base RGB (use with `draw_glass_surface(.., fill_alpha)`).
pub const GLASS_RGB: [u8; 3] = [14, 16, 25];
/// Default translucent glass fill (~78 %).
pub const GLASS_FILL: Color32 = rgba(14, 16, 25, 200);
/// Denser glass for popups/menus (~92 %).
pub const GLASS_FILL_STRONG: Color32 = rgba(16, 18, 28, 235);
/// Default `fill_alpha` for cards and docks.
pub const GLASS_ALPHA: u8 = 200;

// Layered surfaces on top of glass (white tints)
pub const SURFACE_1: Color32 = white_a(8);
pub const SURFACE_2: Color32 = white_a(13);
pub const SURFACE_3: Color32 = white_a(20);
pub const SURFACE_HOVER: Color32 = white_a(18);
pub const SURFACE_ACTIVE: Color32 = white_a(28);

// Hairlines
pub const HAIRLINE: Color32 = white_a(16);
pub const HAIRLINE_STRONG: Color32 = white_a(30);
/// Top-edge specular highlight, `rgba(255,255,255,0.16)`.
pub const SPECULAR: Color32 = white_a(41);
pub const SHADOW: Color32 = black_a(110);

// Text
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(237, 240, 246);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(150, 157, 174);
pub const TEXT_TERTIARY: Color32 = Color32::from_rgb(98, 105, 122);
pub const TEXT_DISABLED: Color32 = Color32::from_rgb(66, 71, 84);

// Accents
/// Electric indigo/blue `#4F8BFF` — primary accent.
pub const ACCENT_BLUE: Color32 = Color32::from_rgb(79, 139, 255);
/// Soft indigo used in ambient glows.
pub const ACCENT_INDIGO: Color32 = Color32::from_rgb(99, 102, 241);
/// Cyan `#38BDF8`.
pub const ACCENT_CYAN: Color32 = Color32::from_rgb(56, 189, 248);
/// Mint `#34D399` — healthy / on.
pub const ACCENT_MINT: Color32 = Color32::from_rgb(52, 211, 153);
/// Amber `#FBBF24` — warning.
pub const ACCENT_AMBER: Color32 = Color32::from_rgb(251, 191, 36);
/// Coral `#FB7185` — error / over budget.
pub const ACCENT_CORAL: Color32 = Color32::from_rgb(251, 113, 133);
/// Violet `#A78BFA`.
pub const ACCENT_VIOLET: Color32 = Color32::from_rgb(167, 139, 250);

/// Translucent accent tints for selected pills / badges.
pub const ACCENT_BLUE_SOFT: Color32 = rgba(79, 139, 255, 46);
pub const ACCENT_MINT_SOFT: Color32 = rgba(52, 211, 153, 40);
pub const ACCENT_AMBER_SOFT: Color32 = rgba(251, 191, 36, 40);
pub const ACCENT_CORAL_SOFT: Color32 = rgba(251, 113, 133, 44);
pub const ACCENT_CYAN_SOFT: Color32 = rgba(56, 189, 248, 40);
pub const ACCENT_VIOLET_SOFT: Color32 = rgba(167, 139, 250, 40);

// Radii (points). `u8` variants plug straight into `CornerRadius::same`.
pub const RADIUS_XS: u8 = 4;
pub const RADIUS_SM: u8 = 6;
pub const RADIUS_MD: u8 = 10;
pub const RADIUS_LG: u8 = 14;
/// Floating cards (top-right inspector).
pub const RADIUS_CARD: u8 = 20;
/// Bottom dock pill.
pub const RADIUS_DOCK: u8 = 26;
/// Fully rounded pill (CornerRadius is clamped to half the height by egui).
pub const RADIUS_PILL: u8 = 255;

// Spacing (points)
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_XL: f32 = 20.0;
pub const SPACE_XXL: f32 = 28.0;

// Type scale (points)
pub const TEXT_SIZE_CAPTION: f32 = 10.5;
pub const TEXT_SIZE_SMALL: f32 = 11.5;
pub const TEXT_SIZE_BODY: f32 = 13.0;
pub const TEXT_SIZE_BUTTON: f32 = 12.5;
pub const TEXT_SIZE_TITLE: f32 = 15.0;
pub const TEXT_SIZE_HEADING: f32 = 18.0;
pub const TEXT_SIZE_KPI: f32 = 28.0;
pub const TEXT_SIZE_MONO: f32 = 11.5;

// Motion
pub const ANIM_FAST_S: f32 = 0.12;
pub const ANIM_MED_S: f32 = 0.22;

// ─────────────────────────────────────────────────────────────────────────────
// Typography
// ─────────────────────────────────────────────────────────────────────────────

/// Font family names registered by [`configure_modern_style`].
pub const FAMILY_MEDIUM: &str = "medium";
pub const FAMILY_SEMIBOLD: &str = "semibold";

pub fn family_medium() -> FontFamily {
    FontFamily::Name(FAMILY_MEDIUM.into())
}
pub fn family_semibold() -> FontFamily {
    FontFamily::Name(FAMILY_SEMIBOLD.into())
}

/// Inter Regular (proportional default).
pub fn font_regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
/// Inter Medium — labels, buttons, tabs.
pub fn font_medium(size: f32) -> FontId {
    FontId::new(size, family_medium())
}
/// Inter SemiBold — headings, KPIs.
pub fn font_semibold(size: f32) -> FontId {
    FontId::new(size, family_semibold())
}
/// Cascadia Mono — numbers, console, registers.
pub fn font_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

const FONT_DIR: &str = r"C:\Windows\Fonts";

fn read_font(file: &str) -> Option<Vec<u8>> {
    let path = std::path::Path::new(FONT_DIR).join(file);
    match std::fs::read(&path) {
        Ok(bytes) if bytes.len() > 1024 => Some(bytes),
        _ => None,
    }
}

/// Registers a font file under `key` if it exists; returns whether it was loaded.
fn try_insert(defs: &mut FontDefinitions, key: &str, file: &str) -> bool {
    match read_font(file) {
        Some(bytes) => {
            defs.font_data
                .insert(key.to_owned(), Arc::new(FontData::from_owned(bytes)));
            true
        }
        None => false,
    }
}

/// Builds font definitions: Inter (Regular/Medium/SemiBold) → Segoe UI Variable → egui defaults,
/// Cascadia Mono → egui defaults. Never panics: every family always ends with egui's built-ins.
pub fn modern_font_definitions() -> FontDefinitions {
    let mut defs = FontDefinitions::default();

    let default_prop: Vec<String> = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let default_mono: Vec<String> = defs
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    let has_regular = try_insert(&mut defs, "inter-regular", "Inter-Regular.ttf");
    let has_medium = try_insert(&mut defs, "inter-medium", "Inter-Medium.ttf");
    let has_semibold = try_insert(&mut defs, "inter-semibold", "Inter-SemiBold.ttf");
    let has_segoe = try_insert(&mut defs, "segoe-ui-variable", "SegUIVar.ttf")
        || try_insert(&mut defs, "segoe-ui-variable", "segoeui.ttf");
    let has_cascadia = try_insert(&mut defs, "cascadia-mono", "CascadiaMono.ttf")
        || try_insert(&mut defs, "cascadia-mono", "CascadiaCode.ttf")
        || try_insert(&mut defs, "cascadia-mono", "consola.ttf");

    // Ordered chain helper: preferred keys (if loaded) followed by fallbacks.
    let chain = |preferred: &[(&str, bool)], tail: &[String]| -> Vec<String> {
        let mut v: Vec<String> = preferred
            .iter()
            .filter(|(_, ok)| *ok)
            .map(|(k, _)| (*k).to_owned())
            .collect();
        for k in tail {
            if !v.contains(k) {
                v.push(k.clone());
            }
        }
        v
    };

    let regular_chain = chain(
        &[
            ("inter-regular", has_regular),
            ("segoe-ui-variable", has_segoe),
        ],
        &default_prop,
    );
    let medium_chain = chain(
        &[
            ("inter-medium", has_medium),
            ("inter-regular", has_regular),
            ("segoe-ui-variable", has_segoe),
        ],
        &default_prop,
    );
    let semibold_chain = chain(
        &[
            ("inter-semibold", has_semibold),
            ("inter-medium", has_medium),
            ("inter-regular", has_regular),
            ("segoe-ui-variable", has_segoe),
        ],
        &default_prop,
    );
    let mut mono_tail = default_mono.clone();
    // Let the monospace face fall back to the UI face for glyphs Cascadia lacks.
    for k in &regular_chain {
        if !mono_tail.contains(k) {
            mono_tail.push(k.clone());
        }
    }
    let mono_chain = chain(&[("cascadia-mono", has_cascadia)], &mono_tail);

    defs.families
        .insert(FontFamily::Proportional, regular_chain);
    defs.families.insert(family_medium(), medium_chain);
    defs.families.insert(family_semibold(), semibold_chain);
    defs.families.insert(FontFamily::Monospace, mono_chain);

    if !(has_regular || has_segoe) {
        log::warn!("ui::theme: Inter / Segoe UI Variable not found, using egui default fonts");
    }
    defs
}

// ─────────────────────────────────────────────────────────────────────────────
// Global style
// ─────────────────────────────────────────────────────────────────────────────

fn widget(
    bg: Color32,
    weak_bg: Color32,
    border: Color32,
    fg: Color32,
    radius: u8,
    expansion: f32,
) -> egui::style::WidgetVisuals {
    egui::style::WidgetVisuals {
        bg_fill: bg,
        weak_bg_fill: weak_bg,
        bg_stroke: Stroke::new(1.0_f32, border),
        corner_radius: CornerRadius::same(radius),
        fg_stroke: Stroke::new(1.5_f32, fg),
        expansion,
    }
}

/// Applies the obsidian/glass visuals to a `Style` (exposed so callers can derive local styles).
pub fn apply_modern_style(style: &mut egui::Style) {
    // Typography
    style.text_styles = [
        (TextStyle::Small, font_regular(TEXT_SIZE_SMALL)),
        (TextStyle::Body, font_regular(TEXT_SIZE_BODY)),
        (TextStyle::Button, font_medium(TEXT_SIZE_BUTTON)),
        (TextStyle::Heading, font_semibold(TEXT_SIZE_HEADING)),
        (TextStyle::Monospace, font_mono(TEXT_SIZE_MONO)),
        (
            TextStyle::Name("caption".into()),
            font_medium(TEXT_SIZE_CAPTION),
        ),
        (
            TextStyle::Name("title".into()),
            font_semibold(TEXT_SIZE_TITLE),
        ),
        (TextStyle::Name("kpi".into()), font_semibold(TEXT_SIZE_KPI)),
    ]
    .into();

    // Spacing
    let s = &mut style.spacing;
    s.item_spacing = Vec2::new(8.0, 8.0);
    s.button_padding = Vec2::new(12.0, 5.0);
    s.window_margin = Margin::same(14);
    s.menu_margin = Margin::same(8);
    s.indent = 16.0;
    s.interact_size = Vec2::new(36.0, 26.0);
    s.slider_width = 150.0;
    s.slider_rail_height = 4.0;
    s.combo_width = 120.0;
    s.text_edit_width = 200.0;
    s.icon_width = 15.0;
    s.icon_width_inner = 8.0;
    s.icon_spacing = 6.0;
    s.tooltip_width = 260.0;
    s.menu_spacing = 4.0;
    s.combo_height = 220.0;
    s.scroll = egui::style::ScrollStyle::floating();
    s.scroll.bar_width = 6.0;
    s.scroll.floating_width = 3.0;
    s.scroll.handle_min_length = 24.0;

    // Interaction & motion
    style.interaction.tooltip_delay = 0.25;
    style.interaction.show_tooltips_only_when_still = false;
    style.interaction.selectable_labels = false;
    style.animation_time = ANIM_FAST_S;

    // Visuals
    let v = &mut style.visuals;
    v.dark_mode = true;
    v.override_text_color = None;
    v.panel_fill = BG_OBSIDIAN;
    v.window_fill = GLASS_FILL_STRONG;
    v.window_stroke = Stroke::new(1.0_f32, HAIRLINE);
    v.window_corner_radius = CornerRadius::same(RADIUS_LG);
    v.window_shadow = Shadow {
        offset: [0, 14],
        blur: 40,
        spread: 0,
        color: black_a(120),
    };
    v.popup_shadow = Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: black_a(110),
    };
    v.window_highlight_topmost = false;
    v.menu_corner_radius = CornerRadius::same(RADIUS_MD);
    v.faint_bg_color = white_a(5);
    v.extreme_bg_color = BG_WELL;
    v.code_bg_color = white_a(10);
    v.hyperlink_color = ACCENT_CYAN;
    v.warn_fg_color = ACCENT_AMBER;
    v.error_fg_color = ACCENT_CORAL;
    v.selection.bg_fill = rgba(79, 139, 255, 110);
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT_BLUE);
    v.text_cursor.stroke = Stroke::new(1.5_f32, ACCENT_BLUE);
    v.resize_corner_size = 10.0;
    v.clip_rect_margin = 3.0;
    v.button_frame = true;
    v.collapsing_header_frame = false;
    v.indent_has_left_vline = true;
    v.striped = false;
    v.slider_trailing_fill = true;
    v.handle_shape = HandleShape::Circle;
    v.interact_cursor = Some(egui::CursorIcon::PointingHand);
    v.image_loading_spinners = true;

    let w = &mut v.widgets;
    // Labels, separators, frames.
    w.noninteractive = widget(
        SURFACE_1,
        SURFACE_1,
        HAIRLINE,
        TEXT_SECONDARY,
        RADIUS_MD,
        0.0,
    );
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_SECONDARY);
    // Buttons / checkbox / slider at rest: barely-there glass tint, no border.
    w.inactive = widget(
        SURFACE_3,
        SURFACE_2,
        Color32::TRANSPARENT,
        TEXT_PRIMARY,
        RADIUS_MD,
        0.0,
    );
    // Hover: lift + hairline.
    w.hovered = widget(
        white_a(30),
        SURFACE_HOVER,
        HAIRLINE_STRONG,
        Color32::WHITE,
        RADIUS_MD,
        0.5,
    );
    // Pressed / dragged: accent-tinted.
    w.active = widget(
        rgba(79, 139, 255, 150),
        rgba(79, 139, 255, 64),
        rgba(79, 139, 255, 200),
        Color32::WHITE,
        RADIUS_MD,
        0.5,
    );
    // Open combo boxes / menus.
    w.open = widget(
        SURFACE_3,
        SURFACE_2,
        HAIRLINE_STRONG,
        TEXT_PRIMARY,
        RADIUS_MD,
        0.0,
    );
}

/// Configures fonts + crisp dark obsidian/glass visuals. Call once (e.g. in the app constructor).
/// Forces the dark theme so a light OS theme can never flip the palette.
pub fn configure_modern_style(ctx: &egui::Context) {
    ctx.set_fonts(modern_font_definitions());
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(apply_modern_style);
    ctx.options_mut(|o| {
        o.tessellation_options.feathering = true;
        o.tessellation_options.feathering_size_in_pixels = 1.0;
        o.tessellation_options.round_text_to_pixels = true;
    });
}

// ─────────────────────────────────────────────────────────────────────────────
// Small widget conveniences shared by the layout + watch stage
// ─────────────────────────────────────────────────────────────────────────────

/// `RichText` presets so call-sites stay consistent.
pub fn text_caption(s: impl Into<String>) -> egui::RichText {
    egui::RichText::new(s)
        .font(font_medium(TEXT_SIZE_CAPTION))
        .color(TEXT_TERTIARY)
}
pub fn text_label(s: impl Into<String>) -> egui::RichText {
    egui::RichText::new(s)
        .font(font_regular(TEXT_SIZE_SMALL + 0.5))
        .color(TEXT_SECONDARY)
}
pub fn text_title(s: impl Into<String>) -> egui::RichText {
    egui::RichText::new(s)
        .font(font_semibold(TEXT_SIZE_TITLE))
        .color(TEXT_PRIMARY)
}
pub fn text_value(s: impl Into<String>) -> egui::RichText {
    egui::RichText::new(s)
        .font(font_mono(TEXT_SIZE_MONO))
        .color(TEXT_PRIMARY)
}
pub fn text_kpi(s: impl Into<String>, color: Color32) -> egui::RichText {
    egui::RichText::new(s)
        .font(font_semibold(TEXT_SIZE_KPI))
        .color(color)
}
