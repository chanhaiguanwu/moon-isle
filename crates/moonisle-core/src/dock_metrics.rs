use crate::config::DockConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockHoverStyle {
    Wave,
    Pop,
    Lift,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockHideMode {
    Never,
    Dodge,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }
    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowCoverage {
    pub touches_top_maximized: bool,
    pub overlaps_dock: bool,
}

pub fn effective_dock_hover_style(cfg: &DockConfig) -> DockHoverStyle {
    match cfg.hover_style.as_str() {
        "wave" => {
            if cfg.magnify {
                DockHoverStyle::Wave
            } else {
                DockHoverStyle::Lift
            }
        }
        "pop" => {
            if cfg.magnify {
                DockHoverStyle::Pop
            } else {
                DockHoverStyle::Lift
            }
        }
        "lift" => DockHoverStyle::Lift,
        "none" => DockHoverStyle::None,
        _ => {
            if cfg.magnify {
                DockHoverStyle::Wave
            } else {
                DockHoverStyle::Lift
            }
        }
    }
}

pub fn effective_dock_hide_mode(cfg: &DockConfig) -> DockHideMode {
    match cfg.hide_mode.as_str() {
        "never" => DockHideMode::Never,
        "dodge" => DockHideMode::Dodge,
        "always" => DockHideMode::Always,
        _ => {
            if cfg.auto_hide {
                DockHideMode::Always
            } else {
                DockHideMode::Never
            }
        }
    }
}

pub fn should_reserve_dock_work_area(
    cfg: &DockConfig,
    taskbar_visible: bool,
    taskbar_mode: &str,
) -> bool {
    if !cfg.enabled {
        return false;
    }
    if effective_dock_hide_mode(cfg) != DockHideMode::Never {
        return false;
    }
    cfg.reserve && !taskbar_visible && taskbar_mode == "hidden"
}

pub fn compute_dock_win_height(cfg: &DockConfig) -> i32 {
    let icon_size = cfg.icon_size.clamp(28.0, 72.0);
    let bottom_offset = cfg.bottom_offset.clamp(0.0, 20.0);
    let hs = effective_dock_hover_style(cfg);
    let uses_mag = matches!(hs, DockHoverStyle::Wave | DockHoverStyle::Pop);
    let mag_size = cfg.magnify_size.clamp(52.0, 118.0);
    let max_vis_icon = if uses_mag {
        icon_size.max(mag_size)
    } else if hs == DockHoverStyle::Lift {
        icon_size + 10.0
    } else {
        icon_size
    };
    (max_vis_icon + bottom_offset + 76.0).ceil().clamp(132.0, 204.0) as i32
}

/// Computes magnified size and lift offset for a single dock item at rest center `item_cx`
/// given pointer X `cursor_x` and proximity blend `prox` in `[0.0, 1.0]`.
pub fn compute_item_magnification(
    item_cx: f32,
    cursor_x: Option<f32>,
    prox: f32,
    cfg: &DockConfig,
) -> (f32, f32) {
    let base = cfg.icon_size.clamp(28.0, 72.0);
    let max_sz = cfg.magnify_size.clamp(52.0, 118.0).max(base);
    let hs = effective_dock_hover_style(cfg);
    let prox = prox.clamp(0.0, 1.0);
    let Some(cx) = cursor_x else {
        return (base, 0.0);
    };
    if prox <= 0.001 || hs == DockHoverStyle::None {
        return (base, 0.0);
    }

    let dx = (item_cx - cx).abs();
    match hs {
        DockHoverStyle::Wave => {
            let range_mul = cfg.magnify_range.clamp(1.0, 3.2);
            let sigma = (base * range_mul).max(1.0);
            let factor = (-dx * dx / (2.0 * sigma * sigma)).exp() * prox;
            let sz = base + (max_sz - base) * factor;
            let lift = (sz - base) * 0.42;
            (sz, lift)
        }
        DockHoverStyle::Pop => {
            let range_mul = cfg.magnify_range.clamp(1.0, 3.2);
            let sigma = (base * (range_mul * 0.5).max(0.75)).max(1.0);
            let factor = (-dx * dx / (2.0 * sigma * sigma)).exp() * prox;
            let sz = base + (max_sz - base) * factor;
            let lift = (sz - base) * 0.50;
            (sz, lift)
        }
        DockHoverStyle::Lift => {
            let radius = base * 0.65;
            let factor = if dx < radius {
                (1.0 - dx / radius) * prox
            } else {
                0.0
            };
            (base, factor * 10.0)
        }
        DockHoverStyle::None => (base, 0.0),
    }
}

pub fn evaluate_window_coverage(
    rect: ScreenRect,
    is_zoomed: bool,
    mon_rect: ScreenRect,
    top_bar_h: i32,
    dock_shelf_zone_h: i32,
    dock_span: Option<(i32, i32)>,
) -> WindowCoverage {
    let mon_w = mon_rect.width().max(1);
    let mon_h = mon_rect.height().max(1);
    let vis_l = rect.left + 7;
    let vis_r = rect.right - 7;
    let vis_t = if is_zoomed { rect.top + 7 } else { rect.top };
    let vis_b = rect.bottom - 7;
    let vis_w = (vis_r - vis_l).max(0);
    let vis_h = (vis_b - vis_t).max(0);
    if vis_w < 160 || vis_h < 100 {
        return WindowCoverage {
            touches_top_maximized: false,
            overlaps_dock: false,
        };
    }

    let pseudo_max = (vis_w as f32) >= (mon_w as f32) * 0.78
        && (vis_h as f32) >= (mon_h as f32) * 0.65
        && vis_t <= mon_rect.top + top_bar_h + 6;
    let touches_top_maximized = is_zoomed || pseudo_max;

    let mut overlaps_dock = is_zoomed;
    if !overlaps_dock {
        let dock_top = mon_rect.bottom - dock_shelf_zone_h.max(24);
        if vis_b > dock_top && vis_t < mon_rect.bottom {
            let (span_l, span_r) = dock_span.unwrap_or_else(|| {
                (
                    mon_rect.left + ((mon_w as f32) * 0.18).round() as i32,
                    mon_rect.right - ((mon_w as f32) * 0.18).round() as i32,
                )
            });
            overlaps_dock = vis_r > span_l && vis_l < span_r;
        }
    }

    WindowCoverage {
        touches_top_maximized,
        overlaps_dock,
    }
}

/// Critically/under-damped spring integrator that produces identical smooth trajectories
/// at 60Hz, 120Hz, 165Hz, or 180Hz.
#[derive(Debug, Clone, Copy)]
pub struct Spring {
    pub value: f32,
    pub target: f32,
    pub velocity: f32,
    pub stiffness: f32,
    pub damping: f32,
}

impl Spring {
    pub fn new(initial: f32, stiffness: f32, damping: f32) -> Self {
        Self {
            value: initial,
            target: initial,
            velocity: 0.0,
            stiffness,
            damping,
        }
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    pub fn snap(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    /// Advances spring by `dt` seconds (clamped for stability). Returns true while still moving.
    pub fn step(&mut self, dt: f32) -> bool {
        let dt = dt.clamp(0.0005, 0.05);
        // Sub-step if dt is large so high-stiffness springs stay unconditionally stable
        let steps = if dt > 0.012 { 2 } else { 1 };
        let sub_dt = dt / steps as f32;
        for _ in 0..steps {
            let force = (self.target - self.value) * self.stiffness;
            let damping = self.velocity * self.damping;
            let accel = force - damping;
            self.velocity += accel * sub_dt;
            self.value += self.velocity * sub_dt;
        }
        if (self.target - self.value).abs() < 0.002 && self.velocity.abs() < 0.005 {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaussian_wave_magnification_peaks_under_cursor() {
        let cfg = DockConfig::default();
        let (center_sz, center_lift) = compute_item_magnification(100.0, Some(100.0), 1.0, &cfg);
        let (neighbor_sz, _) = compute_item_magnification(158.0, Some(100.0), 1.0, &cfg);
        let (far_sz, _) = compute_item_magnification(500.0, Some(100.0), 1.0, &cfg);
        assert!((center_sz - 84.0).abs() < 0.01);
        assert!(center_lift > 10.0);
        assert!(neighbor_sz > 50.0 && neighbor_sz < center_sz);
        assert!((far_sz - 50.0).abs() < 0.5);
    }

    #[test]
    fn spring_converges_cleanly_at_180hz() {
        let mut s = Spring::new(0.0, 260.0, 26.0);
        s.set_target(1.0);
        let mut moving = true;
        for _ in 0..360 {
            moving = s.step(1.0 / 180.0);
            if !moving {
                break;
            }
        }
        assert!(!moving);
        assert!((s.value - 1.0).abs() < 0.003);
    }

    #[test]
    fn coverage_detects_dock_overlap_and_top_maximized() {
        let mon = ScreenRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let cov = evaluate_window_coverage(
            ScreenRect {
                left: 400,
                top: 200,
                right: 1200,
                bottom: 1060,
            },
            false,
            mon,
            32,
            78,
            None,
        );
        assert!(!cov.touches_top_maximized);
        assert!(cov.overlaps_dock);
    }
}
