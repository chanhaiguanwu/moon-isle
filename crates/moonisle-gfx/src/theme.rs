use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb_u8(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a,
        }
    }

    pub const fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            r: self.r + (other.r - self.r) * t,
            g: self.g + (other.g - self.g) * t,
            b: self.b + (other.b - self.b) * t,
            a: self.a + (other.a - self.a) * t,
        }
    }

    pub const fn to_d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub accent: Color,
    pub danger: Color,
    pub success: Color,
    pub warn: Color,
    pub purple: Color,
    pub glass_bg: Color,
    pub glass_bg_strong: Color,
    pub glass_top_sheen: Color,
    pub glass_border: Color,
    pub glass_outer_ring: Color,
    pub glass_shadow: Color,
    pub glass_hover: Color,
    pub glass_divider: Color,
    pub text: Color,
    pub text_muted: Color,
    pub text_tertiary: Color,
    pub dot_color: Color,
    pub page_bg: Color,
    pub card_bg: Color,
    pub input_bg: Color,
    pub surface_card: Color,
    pub surface_card_hover: Color,
    pub slider_track: Color,
    pub island_bg: Color,
    pub island_border: Color,
}

impl Theme {
    pub const LIGHT: Self = Self {
        dark: false,
        accent: Color::rgb_u8(0, 122, 255, 1.0),
        danger: Color::rgb_u8(255, 59, 48, 1.0),
        success: Color::rgb_u8(52, 199, 89, 1.0),
        warn: Color::rgb_u8(255, 149, 0, 1.0),
        purple: Color::rgb_u8(175, 82, 222, 1.0),
        glass_bg: Color::rgb_u8(246, 247, 252, 0.80),
        glass_bg_strong: Color::rgb_u8(250, 250, 254, 0.93),
        glass_top_sheen: Color::rgba(1.0, 1.0, 1.0, 0.42),
        glass_border: Color::rgba(1.0, 1.0, 1.0, 0.65),
        glass_outer_ring: Color::rgba(0.0, 0.0, 0.0, 0.14),
        glass_shadow: Color::rgba(0.0, 0.0, 0.0, 0.22),
        glass_hover: Color::rgba(0.0, 0.0, 0.0, 0.08),
        glass_divider: Color::rgba(0.0, 0.0, 0.0, 0.16),
        text: Color::rgb_u8(28, 28, 30, 1.0),
        text_muted: Color::rgb_u8(28, 28, 30, 0.68),
        text_tertiary: Color::rgb_u8(110, 110, 115, 0.85),
        dot_color: Color::rgb_u8(24, 24, 28, 0.80),
        page_bg: Color::rgb_u8(245, 245, 247, 0.96),
        card_bg: Color::rgb_u8(255, 255, 255, 0.92),
        input_bg: Color::rgb_u8(118, 118, 128, 0.14),
        surface_card: Color::rgba(0.0, 0.0, 0.0, 0.052),
        surface_card_hover: Color::rgba(0.0, 0.0, 0.0, 0.098),
        slider_track: Color::rgba(0.0, 0.0, 0.0, 0.13),
        island_bg: Color::rgb_u8(16, 16, 20, 0.94),
        island_border: Color::rgba(1.0, 1.0, 1.0, 0.18),
    };

    pub const DARK: Self = Self {
        dark: true,
        accent: Color::rgb_u8(10, 132, 255, 1.0),
        danger: Color::rgb_u8(255, 69, 58, 1.0),
        success: Color::rgb_u8(48, 209, 88, 1.0),
        warn: Color::rgb_u8(255, 159, 10, 1.0),
        purple: Color::rgb_u8(191, 90, 242, 1.0),
        glass_bg: Color::rgb_u8(28, 29, 36, 0.80),
        glass_bg_strong: Color::rgb_u8(30, 31, 38, 0.93),
        glass_top_sheen: Color::rgba(1.0, 1.0, 1.0, 0.14),
        glass_border: Color::rgba(1.0, 1.0, 1.0, 0.22),
        glass_outer_ring: Color::rgba(0.0, 0.0, 0.0, 0.55),
        glass_shadow: Color::rgba(0.0, 0.0, 0.0, 0.48),
        glass_hover: Color::rgba(1.0, 1.0, 1.0, 0.12),
        glass_divider: Color::rgba(1.0, 1.0, 1.0, 0.20),
        text: Color::rgb_u8(245, 245, 247, 1.0),
        text_muted: Color::rgb_u8(235, 235, 245, 0.68),
        text_tertiary: Color::rgb_u8(152, 152, 160, 0.85),
        dot_color: Color::rgba(1.0, 1.0, 1.0, 0.88),
        page_bg: Color::rgb_u8(26, 26, 30, 0.96),
        card_bg: Color::rgb_u8(42, 42, 48, 0.92),
        input_bg: Color::rgb_u8(118, 118, 128, 0.28),
        surface_card: Color::rgba(1.0, 1.0, 1.0, 0.085),
        surface_card_hover: Color::rgba(1.0, 1.0, 1.0, 0.145),
        slider_track: Color::rgba(1.0, 1.0, 1.0, 0.18),
        island_bg: Color::rgb_u8(12, 12, 16, 0.95),
        island_border: Color::rgba(1.0, 1.0, 1.0, 0.20),
    };

    pub const fn for_mode(dark: bool) -> Self {
        if dark {
            Self::DARK
        } else {
            Self::LIGHT
        }
    }
}
