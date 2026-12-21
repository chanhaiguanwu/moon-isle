use crate::canvas::{GlassCanvas, RectF};
use crate::device::{TextAlign, TextWeight};
use crate::theme::{Color, Theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileGlyph {
    Moon,
    SunWarm,
    BellOff,
    Bolt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerGlyph {
    Lock,
    Sleep,
    Restart,
    Shutdown,
}

pub fn draw_mac_switch(canvas: &GlassCanvas<'_>, rect: RectF, on: bool, theme: &Theme) {
    let r = rect.h * 0.5;
    let track = if on {
        theme.success
    } else {
        theme.slider_track
    };
    canvas.fill_rounded_rect(rect, r, track);
    let knob_r = r - 2.0;
    let kx = if on {
        rect.right() - r
    } else {
        rect.x + r
    };
    canvas.fill_circle(kx, rect.cy(), knob_r, Color::rgba(1.0, 1.0, 1.0, 0.98));
}

pub fn draw_mac_slider(
    canvas: &GlassCanvas<'_>,
    rect: RectF,
    pct_0_100: f32,
    fill_color: Color,
    theme: &Theme,
) {
    let p = (pct_0_100 / 100.0).clamp(0.0, 1.0);
    let track_h = 6.5;
    let track = RectF::new(rect.x, rect.cy() - track_h * 0.5, rect.w, track_h);
    canvas.fill_rounded_rect(track, track_h * 0.5, theme.slider_track);
    let filled_w = (rect.w * p).max(track_h);
    canvas.fill_rounded_rect(
        RectF::new(track.x, track.y, filled_w.min(track.w), track_h),
        track_h * 0.5,
        fill_color,
    );
    let knob_x = rect.x + (rect.w - 15.0) * p + 7.5;
    canvas.fill_circle(knob_x, rect.cy(), 8.0, Color::rgba(1.0, 1.0, 1.0, 0.99));
    canvas.stroke_circle(knob_x, rect.cy(), 8.0, Color::rgba(0.0, 0.0, 0.0, 0.16), 1.0);
}

pub fn slider_value_from_x(rect: RectF, click_x: f32) -> u8 {
    let t = ((click_x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
    (t * 100.0).round() as u8
}

pub fn draw_pill_button(
    canvas: &GlassCanvas<'_>,
    rect: RectF,
    label: &str,
    active: bool,
    hovered: bool,
    theme: &Theme,
) {
    let bg = if active {
        theme.accent
    } else if hovered {
        theme.surface_card_hover
    } else {
        theme.surface_card
    };
    let fg = if active {
        Color::rgba(1.0, 1.0, 1.0, 0.98)
    } else {
        theme.text
    };
    canvas.fill_rounded_rect(rect, rect.h * 0.5, bg);
    if !active {
        canvas.stroke_rounded_rect(
            rect,
            rect.h * 0.5,
            theme.glass_divider.with_alpha(if theme.dark { 0.18 } else { 0.10 }),
            0.8,
        );
    }
    canvas.draw_text_ex(label, rect.inset(8.0, 0.0), 11.8, TextWeight::Medium, fg, TextAlign::Center, false, true);
}

pub fn draw_tile_toggle(
    canvas: &GlassCanvas<'_>,
    rect: RectF,
    title: &str,
    subtitle: &str,
    active: bool,
    hovered: bool,
    accent: Color,
    glyph: TileGlyph,
    theme: &Theme,
) {
    let bg = if active {
        accent.with_alpha(if theme.dark { 0.24 } else { 0.14 })
    } else if hovered {
        theme.surface_card_hover
    } else {
        theme.surface_card
    };
    let border = if active {
        accent.with_alpha(if theme.dark { 0.60 } else { 0.45 })
    } else {
        theme.glass_divider.with_alpha(if theme.dark { 0.22 } else { 0.11 })
    };
    canvas.fill_rounded_rect(rect, 13.0, bg);
    canvas.stroke_rounded_rect(rect, 13.0, border, 1.0);

    let cx = rect.x + 22.0;
    let cy = rect.cy();
    let badge_bg = if active {
        accent
    } else if theme.dark {
        Color::rgba(1.0, 1.0, 1.0, 0.14)
    } else {
        Color::rgba(0.0, 0.0, 0.0, 0.085)
    };
    canvas.fill_circle(cx, cy, 12.5, badge_bg);

    let fg = if active {
        Color::rgba(1.0, 1.0, 1.0, 0.98)
    } else {
        theme.text.with_alpha(0.75)
    };
    draw_tile_glyph(canvas, cx, cy, glyph, fg, badge_bg);

    canvas.draw_text_ex(
        title,
        RectF::new(rect.x + 41.0, rect.y + 7.0, rect.w - 46.0, 18.0),
        12.5,
        TextWeight::SemiBold,
        theme.text,
        TextAlign::Left,
        false,
        true,
    );
    canvas.draw_text_ex(
        subtitle,
        RectF::new(rect.x + 41.0, rect.y + 24.0, rect.w - 46.0, 15.0),
        10.5,
        TextWeight::Normal,
        if active { accent } else { theme.text_muted },
        TextAlign::Left,
        false,
        true,
    );
}

fn draw_tile_glyph(
    c: &GlassCanvas<'_>,
    cx: f32,
    cy: f32,
    glyph: TileGlyph,
    fg: Color,
    cutout_bg: Color,
) {
    match glyph {
        TileGlyph::Moon => {
            c.fill_circle(cx - 0.5, cy, 5.2, fg);
            c.fill_circle(cx + 2.2, cy - 1.5, 4.3, cutout_bg);
        }
        TileGlyph::SunWarm => {
            c.fill_circle(cx, cy, 3.0, fg);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::FRAC_PI_4;
                let (s, cs) = a.sin_cos();
                c.draw_line(
                    cx + cs * 4.6,
                    cy + s * 4.6,
                    cx + cs * 6.5,
                    cy + s * 6.5,
                    fg,
                    1.35,
                );
            }
        }
        TileGlyph::BellOff => {
            // Minimal macOS Focus crescent-minus / DND badge
            c.stroke_circle(cx, cy, 5.4, fg, 1.5);
            c.draw_line(cx - 3.0, cy, cx + 3.0, cy, fg, 1.6);
        }
        TileGlyph::Bolt => {
            // Crisp keep-awake coffee/screen-bolt glyph
            c.draw_line(cx + 1.0, cy - 5.5, cx - 2.6, cy + 0.5, fg, 1.7);
            c.draw_line(cx - 2.6, cy + 0.5, cx + 2.4, cy + 0.5, fg, 1.7);
            c.draw_line(cx + 2.4, cy + 0.5, cx - 1.2, cy + 5.8, fg, 1.7);
        }
    }
}

pub fn draw_power_glyph(c: &GlassCanvas<'_>, cx: f32, cy: f32, glyph: PowerGlyph, fg: Color, bg: Color) {
    match glyph {
        PowerGlyph::Lock => {
            // Padlock shackle + body
            c.stroke_circle(cx, cy - 3.0, 3.8, fg, 1.8);
            c.fill_rounded_rect(RectF::new(cx - 5.8, cy - 1.2, 11.6, 8.6), 2.5, fg);
            c.fill_circle(cx, cy + 2.8, 1.5, bg);
        }
        PowerGlyph::Sleep => {
            // Crescent moon
            c.fill_circle(cx - 0.6, cy, 6.6, fg);
            c.fill_circle(cx + 3.0, cy - 2.0, 5.6, bg);
        }
        PowerGlyph::Restart => {
            // Circular refresh arrow
            c.stroke_circle(cx, cy, 6.2, fg, 1.9);
            c.fill_rounded_rect(RectF::new(cx + 2.0, cy - 8.0, 6.0, 6.0), 1.0, bg);
            // Arrowhead top-right
            c.draw_line(cx + 2.5, cy - 7.6, cx + 5.8, cy - 4.4, fg, 1.9);
            c.draw_line(cx + 5.8, cy - 4.4, cx + 1.6, cy - 3.8, fg, 1.9);
        }
        PowerGlyph::Shutdown => {
            // Classic IEC power symbol: broken ring + vertical stem
            c.stroke_circle(cx, cy + 0.6, 6.4, fg, 2.0);
            c.fill_rounded_rect(RectF::new(cx - 2.8, cy - 7.8, 5.6, 5.2), 1.0, bg);
            c.draw_line(cx, cy - 7.0, cx, cy + 0.5, fg, 2.1);
        }
    }
}
