//! GPUI 视图用的颜色与排版常量。
//!
//! 颜色角色命名参考 Material Design 3，只保留界面实际用到的子集。

use gpui::{Font, FontFallbacks, Hsla, font, rgb};

/// 界面字体：西文用 Noto Sans，它没有的字由 Noto Sans CJK SC 补上。
/// 在根元素上设置一次，子元素继承；单独改 `font_family` 会绕开这里。
pub(crate) fn ui_font() -> Font {
    Font {
        fallbacks: Some(FontFallbacks::from_fonts(vec!["Noto Sans CJK SC".into()])),
        ..font("Noto Sans")
    }
}

pub(crate) const DISPLAY_SIZE: f32 = 26.0;
pub(crate) const HEADLINE_SIZE: f32 = 19.0;
pub(crate) const TITLE_SIZE: f32 = 16.0;
pub(crate) const BODY_SIZE: f32 = 14.0;
pub(crate) const LABEL_SIZE: f32 = 12.0;
pub(crate) const CAPTION_SIZE: f32 = 11.0;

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

/// 颜色角色（0xRRGGBB）。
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

    /// 高对比：纯黑/纯白底，次要文字与主文字同色，描边清晰可见。
    pub(crate) const CONTRAST_DARK: Self = Self {
        surface: 0x0000_0000,
        surface_container_low: 0x0000_0000,
        surface_container: 0x0014_1414,
        surface_container_high: 0x001F_1F1F,
        surface_container_highest: 0x003D_3D3D,
        on_surface: 0x00FF_FFFF,
        on_surface_variant: 0x00FF_FFFF,
        outline_variant: 0x00FF_FFFF,
        primary: 0x00FF_E600,
        on_primary: 0x0000_0000,
        secondary_container: 0x00FF_E600,
        on_secondary_container: 0x0000_0000,
        error: 0x00FF_9A8F,
        error_container: 0x0060_0000,
        on_error_container: 0x00FF_FFFF,
        ..Self::DARK
    };

    pub(crate) const CONTRAST_LIGHT: Self = Self {
        surface: 0x00FF_FFFF,
        surface_container_low: 0x00FF_FFFF,
        surface_container: 0x00F2_F2F2,
        surface_container_high: 0x00E6_E6E6,
        surface_container_highest: 0x00C4_C4C4,
        on_surface: 0x0000_0000,
        on_surface_variant: 0x0000_0000,
        outline_variant: 0x0000_0000,
        primary: 0x0030_1499,
        on_primary: 0x00FF_FFFF,
        secondary_container: 0x0030_1499,
        on_secondary_container: 0x00FF_FFFF,
        error: 0x0090_0000,
        ..Self::LIGHT
    };

    pub(crate) fn of(dark: bool, high_contrast: bool) -> Self {
        match (dark, high_contrast) {
            (true, false) => Self::DARK,
            (false, false) => Self::LIGHT,
            (true, true) => Self::CONTRAST_DARK,
            (false, true) => Self::CONTRAST_LIGHT,
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(hex: u32) -> f64 {
        let channel = |shift: u32| {
            let value = f64::from((hex >> shift) & 0xFF) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// 正文目标：普通主题 WCAG AA（4.5:1），高对比主题 AAA（7:1）。
    #[test]
    fn text_roles_meet_contrast_targets() {
        for (dark, high_contrast) in [(true, false), (false, false), (true, true), (false, true)] {
            let p = Palette::of(dark, high_contrast);
            let target = if high_contrast { 7.0 } else { 4.5 };
            let pairs = [
                ("on_surface", p.on_surface, p.surface),
                ("on_surface/high", p.on_surface, p.surface_container_high),
                ("variant", p.on_surface_variant, p.surface_container_low),
                (
                    "variant/container",
                    p.on_surface_variant,
                    p.surface_container,
                ),
                (
                    "variant/high",
                    p.on_surface_variant,
                    p.surface_container_high,
                ),
                ("on_primary", p.on_primary, p.primary),
                (
                    "on_secondary",
                    p.on_secondary_container,
                    p.secondary_container,
                ),
                ("primary text", p.primary, p.surface_container_low),
                ("error text", p.error, p.surface_container),
                ("on_error", p.on_error_container, p.error_container),
            ];
            for (name, text, background) in pairs {
                let ratio = contrast(text, background);
                assert!(
                    ratio >= target,
                    "{name} dark={dark} hc={high_contrast}: {ratio:.2} < {target}"
                );
            }
        }
    }
}
