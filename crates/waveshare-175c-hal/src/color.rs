//! Fast `#![no_std]` RGB565 color & circular 466×466 AMOLED geometry helpers.
//!
//! Designed for 60 FPS rendering on ESP32-S3 without slow `f64` math or division in inner loops.

use crate::hw::{DISPLAY_HEIGHT, DISPLAY_RADIUS, DISPLAY_WIDTH};

/// Pack 8-bit R, G, B into a 16-bit RGB565 value (`RRRRR_GGGGGG_BBBBB`).
#[inline(always)]
pub const fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    (((r as u16) & 0xF8) << 8) | (((g as u16) & 0xFC) << 3) | ((b as u16) >> 3)
}

/// Convert RGB565 to big-endian byte pair (wire order expected by CO5300 QSPI).
#[inline(always)]
pub const fn rgb565_be(c: u16) -> [u8; 2] {
    c.to_be_bytes()
}

/// Unpack RGB565 to 8-bit `(r, g, b)`.
#[inline(always)]
pub const fn rgb565_to_rgb888(c: u16) -> (u8, u8, u8) {
    let r = ((c >> 11) & 0x1F) as u8;
    let g = ((c >> 5) & 0x3F) as u8;
    let b = (c & 0x1F) as u8;
    (
        (r << 3) | (r >> 2),
        (g << 2) | (g >> 4),
        (b << 3) | (b >> 2),
    )
}

/// Fast branchless RGB565 alpha blend (`alpha` in `0..=31`, 5-bit alpha — 32 levels).
/// Uses a single 32-bit bit-packed multiply (~4 Xtensa cycles vs ~40 for float blend!).
#[inline(always)]
pub const fn blend_rgb565_5bit(bg: u16, fg: u16, alpha5: u8) -> u16 {
    let a = (alpha5 as u32) & 0x1F;
    let bg32 = ((bg as u32) | ((bg as u32) << 16)) & 0x07E0_F81F;
    let fg32 = ((fg as u32) | ((fg as u32) << 16)) & 0x07E0_F81F;
    let res = ((((fg32.wrapping_sub(bg32)).wrapping_mul(a)) >> 5).wrapping_add(bg32)) & 0x07E0_F81F;
    (res | (res >> 16)) as u16
}

/// Integer square root (fast bit-by-bit, no FPU needed).
#[inline]
pub const fn isqrt_u32(n: u32) -> u32 {
    let mut x = n;
    let mut y = 0u32;
    let mut bit = 1u32 << 30;
    while bit > x {
        bit >>= 2;
    }
    while bit != 0 {
        if x >= y + bit {
            x -= y + bit;
            y = (y >> 1) + bit;
        } else {
            y >>= 1;
        }
        bit >>= 2;
    }
    y
}

/// Compute the visible horizontal pixel span `(x_start, x_end_exclusive)` for row `y`
/// inside the circular 466×466 AMOLED aperture, aligned to CO5300's 2-pixel requirement!
///
/// Skipping pixels outside the circle saves **21.5%** of per-pixel rendering & QSPI bandwidth.
#[inline]
pub const fn circle_row_span_even(y: u16) -> (u16, u16) {
    if y >= DISPLAY_HEIGHT {
        return (0, 0);
    }
    let r = DISPLAY_RADIUS as i32;
    let dy = (y as i32) - r;
    let r2 = r * r;
    let dy2 = dy * dy;
    if dy2 >= r2 {
        return (DISPLAY_RADIUS & !1, DISPLAY_RADIUS & !1);
    }
    let dx = isqrt_u32((r2 - dy2) as u32) as i32;
    let raw_x0 = r - dx;
    let raw_x1 = r + dx + 1;
    let mut x0 = if raw_x0 < 0 { 0 } else { raw_x0 as u16 };
    let mut x1 = if raw_x1 > DISPLAY_WIDTH as i32 {
        DISPLAY_WIDTH
    } else {
        raw_x1 as u16
    };
    // Align outward to even boundaries for CO5300 CASET requirement
    x0 &= !1;
    x1 = (x1 + 1) & !1;
    if x1 > DISPLAY_WIDTH {
        x1 = DISPLAY_WIDTH;
    }
    (x0, x1)
}
