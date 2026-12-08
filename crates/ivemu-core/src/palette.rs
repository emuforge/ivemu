//! Intellivision 16-color palette (General Instrument AY-3-8915 color processor).
//!
//! Colors `0..=7` are the primary colors (available as foreground in Foreground/Background mode
//! and in Colored Squares); colors `8..=15` are the pastel / secondary colors (available in Color
//! Stack foregrounds, backgrounds, MOBs, and borders).
#![forbid(unsafe_code)]

/// The 16 Intellivision colors in `RGBA8` (`[R, G, B, A]`) format.
pub const PALETTE_RGBA: [[u8; 4]; 16] = [
    [0x00, 0x00, 0x00, 0xFF], // 0: Black
    [0x00, 0x2D, 0xFF, 0xFF], // 1: Blue
    [0xFF, 0x3D, 0x10, 0xFF], // 2: Red
    [0xC9, 0xD4, 0x64, 0xFF], // 3: Tan
    [0x00, 0x78, 0x0F, 0xFF], // 4: Dark Green
    [0x00, 0xA7, 0x20, 0xFF], // 5: Green
    [0xFA, 0xEA, 0x27, 0xFF], // 6: Yellow
    [0xFF, 0xFF, 0xFF, 0xFF], // 7: White
    [0xA7, 0xA8, 0xA8, 0xFF], // 8: Grey
    [0x5A, 0xCB, 0xFF, 0xFF], // 9: Cyan
    [0xFF, 0xA6, 0x00, 0xFF], // 10: Orange
    [0x3C, 0x58, 0x00, 0xFF], // 11: Brown
    [0xFF, 0x32, 0x76, 0xFF], // 12: Pink
    [0xBD, 0x95, 0xFF, 0xFF], // 13: Light Blue
    [0x6C, 0xCD, 0x30, 0xFF], // 14: Yellow-Green
    [0xC8, 0x1A, 0x7D, 0xFF], // 15: Purple
];

/// Returns the `RGBA8` color for STIC palette index `color & 0x0F`.
#[inline]
#[must_use]
pub const fn rgba(color: u8) -> [u8; 4] {
    PALETTE_RGBA[(color & 0x0F) as usize]
}
