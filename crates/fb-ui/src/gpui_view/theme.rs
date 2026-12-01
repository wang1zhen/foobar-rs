//! GPUI 视图用的颜色与排版常量。
//!
//! 数值与 `crate::tokens`（Material 3 明暗两套）一致；这里只保留 GPUI 侧用到的
//! 角色，不依赖 egui 类型。`tokens.rs` 仍服务于旧视图，等 egui 移除后这里成为
//! 唯一来源。

use gpui::{FontWeight, Hsla, rgb};

pub(crate) const BODY_FAMILY: &str = "Noto Sans SC";
pub(crate) const DISPLAY_FAMILY: &str = "Space Grotesk";

pub(crate) const DISPLAY_SIZE: f32 = 26.0;
pub(crate) const HEADLINE_SIZE: f32 = 19.0;
pub(crate) const TITLE_SIZE: f32 = 16.0;
pub(crate) const BODY_SIZE: f32 = 14.0;
pub(crate) const LABEL_SIZE: f32 = 12.0;
pub(crate) const CAPTION_SIZE: f32 = 11.0;

pub(crate) const DISPLAY_WEIGHT: FontWeight = FontWeight::MEDIUM;

pub(crate) const SPACE_XS: f32 = 4.0;
pub(crate) const SPACE_S: f32 = 8.0;
pub(crate) const SPACE_M: f32 = 12.0;
pub(crate) const SPACE_L: f32 = 16.0;
pub(crate) const SPACE_XL: f32 = 24.0;

pub(crate) const RADIUS_M: f32 = 12.0;
pub(crate) const RADIUS_L: f32 = 16.0;
pub(crate) const RADIUS_FULL: f32 = 999.0;

pub(crate) const TOP_BAR: f32 = 64.0;
pub(crate) const NAV_ROW: f32 = 44.0;
pub(crate) const TRACK_ROW: f32 = 40.0;

/// 颜色角色，值与 `crate::tokens::Palette` 的 DARK/LIGHT 相同。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Palette {
    pub surface: u32,
    pub surface_container_low: u32,
    pub surface_container: u32,
    pub surface_container_high: u32,
    pub surface_container_highest: u32,
    pub on_surface: u32,
    pub on_surface_variant: u32,
    pub outline_variant: u32,
    pub primary: u32,
    pub on_primary: u32,
    pub primary_container: u32,
    pub on_primary_container: u32,
    pub secondary: u32,
    pub secondary_container: u32,
    pub on_secondary_container: u32,
    pub tertiary: u32,
    pub error: u32,
    pub error_container: u32,
    pub on_error_container: u32,
    pub scrim: u32,
    pub dark: bool,
}

impl Palette {
    pub(crate) const DARK: Self = Self {
        surface: 0x0012_1016,
        surface_container_low: 0x0017_141C,
        surface_container: 0x001D_1923,
        surface_container_high: 0x0026_222E,
        surface_container_highest: 0x0032_2D3B,
        on_surface: 0x00E8_E2EF,
        on_surface_variant: 0x00B5_AEC2,
        outline_variant: 0x003A_3546,
        primary: 0x00C6_B7FF,
        on_primary: 0x002A_1A5E,
        primary_container: 0x003D_2E72,
        on_primary_container: 0x00E7_DEFF,
        secondary: 0x008F_D8C6,
        secondary_container: 0x001C_4941,
        on_secondary_container: 0x00A9_F2DF,
        tertiary: 0x00F2_C879,
        error: 0x00FF_B4AB,
        error_container: 0x0093_000A,
        on_error_container: 0x00FF_DAD6,
        scrim: 0x0000_0000,
        dark: true,
    };

    pub(crate) const LIGHT: Self = Self {
        surface: 0x00EE_E9F5,
        surface_container_low: 0x00FF_FFFF,
        surface_container: 0x00F3_EDFA,
        surface_container_high: 0x00EA_E2F4,
        surface_container_highest: 0x00DF_D6EC,
        on_surface: 0x001B_1A1F,
        on_surface_variant: 0x004A_4658,
        outline_variant: 0x00CB_C4D6,
        primary: 0x005B_3FD1,
        on_primary: 0x00FF_FFFF,
        primary_container: 0x00E7_DEFF,
        on_primary_container: 0x001D_0B52,
        secondary: 0x0000_695C,
        secondary_container: 0x00B8_F0E2,
        on_secondary_container: 0x0000_201C,
        tertiary: 0x007A_5A00,
        error: 0x00BA_1A1A,
        error_container: 0x00FF_DAD6,
        on_error_container: 0x0041_0002,
        scrim: 0x0000_0000,
        dark: false,
    };

    pub(crate) fn of(dark: bool) -> Self {
        if dark { Self::DARK } else { Self::LIGHT }
    }
}

/// 十六进制颜色转 GPUI 颜色。
pub(crate) fn color(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// 两色线性混合，用于封面占位底色。
pub(crate) fn mix(a: u32, b: u32, t: f32) -> Hsla {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x: u32, y: u32| {
        let x = ((x >> 16) & 0xFF) as f32;
        let y = ((y >> 16) & 0xFF) as f32;
        (x + (y - x) * t).round() as u32
    };
    let r = lerp(a, b);
    let g = lerp(a << 8, b << 8);
    let bl = lerp(a << 16, b << 16);
    rgb((r << 16) | (g << 8) | bl).into()
}

/// 封面占位用的四种强调色种子。
pub(crate) fn cover_tint(p: &Palette, seed: u32) -> u32 {
    let tints = [p.primary, p.secondary, p.tertiary, p.error];
    tints[seed as usize % tints.len()]
}

/// 封面占位底色：容器色与种子色混合。
pub(crate) fn cover_base(p: &Palette, seed: u32) -> Hsla {
    mix(p.surface_container_highest, cover_tint(p, seed), 0.18)
}
