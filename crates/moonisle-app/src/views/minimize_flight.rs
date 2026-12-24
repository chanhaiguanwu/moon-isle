use moonisle_gfx::canvas::{GlassCanvas, PhosphorWeight, RectF};
use moonisle_gfx::device::GpuDevice;
use moonisle_gfx::surface::{ComposedWindow, WindowSpec};
use moonisle_gfx::theme::Color;
use moonisle_win32::minimize_watch::MinimizedWindowInfo;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;

const MAX_ACTIVE_FLIGHTS: usize = 4;
const FLIGHT_DURATION_SEC: f32 = 0.56;
const START_ICON_SIZE: f32 = 68.0;
const END_ICON_SIZE: f32 = 24.0;
const IDLE_SWAPCHAIN_RELEASE_AFTER: Duration = Duration::from_secs(45);

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 - edge0).abs() <= f32::EPSILON {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[derive(Debug, Clone)]
pub struct FlightArrival {
    pub app_name: String,
    pub icon_key: String,
}

#[derive(Debug, Clone, Copy)]
pub struct FlightFrame {
    pub rect: RectF,
    pub radius: f32,
    pub alpha: f32,
}

/// Computes a smooth, unhurried app-icon arc into the Dynamic Island.
pub fn sample_flight_frame(start_center: (f32, f32), dst_center: (f32, f32), t: f32) -> FlightFrame {
    let t = t.clamp(0.0, 1.0);
    let e_pos = if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) * 0.5
    };
    let cx = start_center.0 + (dst_center.0 - start_center.0) * e_pos;
    let cy = start_center.1 + (dst_center.1 - start_center.1) * e_pos - (t * (1.0 - t)) * 36.0;
    let e_scale = smoothstep(0.10, 0.96, t);
    let size = START_ICON_SIZE + (END_ICON_SIZE - START_ICON_SIZE) * e_scale;
    let radius = size * (0.24 + 0.26 * e_scale);
    let alpha = smoothstep(0.0, 0.14, t) * (1.0 - smoothstep(0.78, 1.0, t));
    FlightFrame {
        rect: RectF::new(cx - size * 0.5, cy - size * 0.5, size, size),
        radius,
        alpha,
    }
}

struct ActiveFlight {
    start_center: (f32, f32),
    dst_logical: (f32, f32),
    elapsed: f32,
    duration: f32,
    swallow_sent: bool,
    app_name: String,
    icon_key: String,
    icon_bmp: Option<ID2D1Bitmap1>,
}

pub struct MinimizeFlightOverlay {
    win: Option<ComposedWindow>,
    screen_w: i32,
    screen_h: i32,
    flights: Vec<ActiveFlight>,
    dirty: bool,
    needs_clear_frame: bool,
    idle_since: Option<Instant>,
}

impl MinimizeFlightOverlay {
    pub fn new(screen_w: i32, screen_h: i32) -> Self {
        Self {
            win: None,
            screen_w,
            screen_h,
            flights: Vec::new(),
            dirty: false,
            needs_clear_frame: false,
            idle_since: None,
        }
    }

    fn ensure_window(&mut self) -> Option<&mut ComposedWindow> {
        if self.win.is_none() {
            let mut win = ComposedWindow::new(
                "MacDesk Minimize Flight",
                WindowSpec {
                    x: 0,
                    y: 0,
                    width: self.screen_w.max(320),
                    height: self.screen_h.max(240),
                    topmost: true,
                    no_activate: true,
                    accept_drops: false,
                    desktop_layer: false,
                },
            )
            .ok()?;
            win.set_click_through(true);
            let scale = win.dpi_scale.max(0.5);
            let lw = (self.screen_w as f32 / scale).ceil() as i32;
            let lh = (self.screen_h as f32 / scale).ceil() as i32;
            win.set_bounds(0, 0, lw.max(320), lh.max(240));
            self.win = Some(win);
        }
        self.win.as_mut()
    }

    pub fn spawn(
        &mut self,
        gpu: &GpuDevice,
        info: &MinimizedWindowInfo,
        dst_logical: (f32, f32),
        icon_key: &str,
        anchor_hwnd: HWND,
    ) {
        let scale = {
            let Some(win) = self.ensure_window() else {
                return;
            };
            win.dpi_scale.max(0.5)
        };
        let logical_w = (self.screen_w as f32 / scale).max(320.0);
        let logical_h = (self.screen_h as f32 / scale).max(240.0);
        let raw_cx = ((info.rect.0 + info.rect.2) as f32 * 0.5) / scale;
        let raw_cy = ((info.rect.1 + info.rect.3) as f32 * 0.5) / scale;
        let start_center = (
            raw_cx.clamp(48.0, (logical_w - 48.0).max(48.0)),
            raw_cy.clamp(64.0, (logical_h - 48.0).max(64.0)),
        );
        let icon_bmp = info
            .icon
            .as_ref()
            .and_then(|ic| gpu.get_or_upload_bgra(icon_key, ic.width, ic.height, &ic.pixels))
            .or_else(|| gpu.get_cached_bitmap(icon_key));

        if self.flights.len() >= MAX_ACTIVE_FLIGHTS {
            self.flights.remove(0);
        }
        self.flights.push(ActiveFlight {
            start_center,
            dst_logical,
            elapsed: 0.0,
            duration: FLIGHT_DURATION_SEC,
            swallow_sent: false,
            app_name: info.app_name.clone(),
            icon_key: icon_key.to_string(),
            icon_bmp,
        });
        if let Some(win) = self.win.as_mut() {
            win.show_below(anchor_hwnd);
        }
        self.idle_since = None;
        self.needs_clear_frame = false;
        self.dirty = true;
    }

    /// Advances active minimize flights. Returns `(animating, arrivals)`.
    pub fn tick(&mut self, dt: f32) -> (bool, Vec<FlightArrival>) {
        if self.flights.is_empty() {
            if let Some(since) = self.idle_since {
                if since.elapsed() >= IDLE_SWAPCHAIN_RELEASE_AFTER {
                    if let Some(win) = self.win.as_mut() {
                        win.hide_and_release();
                    }
                    self.idle_since = None;
                }
            }
            return (self.needs_clear_frame, Vec::new());
        }
        let step = dt.clamp(0.001, 0.05);
        let mut arrivals = Vec::new();
        for f in &mut self.flights {
            f.elapsed += step;
            if !f.swallow_sent && f.elapsed / f.duration >= 0.78 {
                f.swallow_sent = true;
                arrivals.push(FlightArrival {
                    app_name: f.app_name.clone(),
                    icon_key: f.icon_key.clone(),
                });
            }
        }
        self.flights.retain(|f| f.elapsed < f.duration);
        self.dirty = true;
        if self.flights.is_empty() {
            // Render one explicit transparent clear frame before hiding so no ghost pixels linger.
            self.needs_clear_frame = true;
            self.idle_since = Some(Instant::now());
            return (true, arrivals);
        }
        (true, arrivals)
    }

    pub fn render(&mut self, gpu: &GpuDevice) -> bool {
        if self.needs_clear_frame {
            if let Some(win) = self.win.as_mut() {
                let _ = win.render(gpu, |_| {});
                win.hide_keep_swapchain();
            }
            self.needs_clear_frame = false;
            self.dirty = false;
            return true;
        }
        if !self.dirty || self.flights.is_empty() {
            return false;
        }
        let Some(win) = self.win.as_mut() else {
            self.dirty = false;
            return false;
        };
        let flights = &self.flights;
        let _ = win.render(gpu, |c: &mut GlassCanvas<'_>| {
            for f in flights {
                let t = (f.elapsed / f.duration).clamp(0.0, 1.0);
                let frame = sample_flight_frame(f.start_center, f.dst_logical, t);
                if frame.alpha <= 0.01 {
                    continue;
                }
                c.fill_radial_glow(
                    frame.rect.cx(),
                    frame.rect.cy(),
                    frame.rect.w * 0.72,
                    Color::rgba(0.55, 0.75, 1.0, 0.16 * frame.alpha),
                );
                c.fill_rounded_rect(
                    frame.rect,
                    frame.radius,
                    Color::rgb_u8(22, 24, 32, 0.84 * frame.alpha),
                );
                c.stroke_rounded_rect(
                    frame.rect.inset(0.5, 0.5),
                    frame.radius,
                    Color::rgba(1.0, 1.0, 1.0, 0.24 * frame.alpha),
                    1.0,
                );
                let pad = frame.rect.w * 0.14;
                let icon_r = frame.rect.inset(pad, pad);
                if let Some(ref icon_bmp) = f.icon_bmp {
                    c.with_rounded_clip_opacity(
                        icon_r,
                        (icon_r.w * 0.20).min(12.0),
                        frame.alpha,
                        |c| {
                            c.draw_bitmap_cover_linear(icon_r, icon_bmp, 1.0);
                        },
                    );
                } else {
                    c.draw_phosphor_icon(
                        "app-window",
                        icon_r,
                        Color::rgba(0.75, 0.88, 1.0, frame.alpha),
                        PhosphorWeight::Regular,
                    );
                }
            }
        });
        self.dirty = false;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_flight_frame_shrinks_rises_and_fades() {
        let start = (960.0, 540.0);
        let dst = (960.0, 18.0);
        let f0 = sample_flight_frame(start, dst, 0.0);
        let f1 = sample_flight_frame(start, dst, 0.5);
        let f2 = sample_flight_frame(start, dst, 1.0);

        assert!(f0.rect.w <= START_ICON_SIZE + 0.01);
        assert!(f1.rect.w < f0.rect.w && f2.rect.w < f1.rect.w);
        assert!((f2.rect.w - END_ICON_SIZE).abs() < 0.01);
        assert!(f1.rect.cy() < f0.rect.cy() && f2.rect.cy() < f1.rect.cy());
        assert_eq!(f0.alpha, 0.0);
        assert!(f1.alpha > 0.9);
        assert_eq!(f2.alpha, 0.0);
        assert!(f2.rect.x.is_finite() && f2.rect.y.is_finite());
    }
}
