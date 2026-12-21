use crate::device::{GpuDevice, TextAlign, TextWeight};
use crate::theme::{Color, Theme};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP, D2D_RECT_F, D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, ID2D1Factory, ID2D1PathGeometry, ID2D1RenderTarget,
    ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT,
    D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL,
    D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_GAMMA_2_2, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_LAYER_OPTIONS1_NONE,
    D2D1_LAYER_PARAMETERS1, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_SWEEP_DIRECTION_CLOCKWISE,
};
use windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS;
use windows_numerics::{Matrix3x2, Vector2};

/// Phosphor-inspired icon rendering styles. The paths are hand-drawn here;
/// no Phosphor font or image assets are bundled. Phosphor Icons are MIT licensed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhosphorWeight {
    Regular,
    Fill,
    Duotone,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn cx(self) -> f32 {
        self.x + self.w * 0.5
    }

    pub fn cy(self) -> f32 {
        self.y + self.h * 0.5
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    pub fn inset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: (self.w - dx * 2.0).max(0.0),
            h: (self.h - dy * 2.0).max(0.0),
        }
    }

    pub fn to_d2d(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }
}

pub struct GlassCanvas<'a> {
    pub gpu: &'a GpuDevice,
    pub ctx: &'a ID2D1DeviceContext,
    solid_brush: &'a ID2D1SolidColorBrush,
    pub width: f32,
    pub height: f32,
}

impl<'a> GlassCanvas<'a> {
    pub fn new(
        gpu: &'a GpuDevice,
        ctx: &'a ID2D1DeviceContext,
        solid_brush: &'a ID2D1SolidColorBrush,
        width: f32,
        height: f32,
    ) -> Self {
        Self {
            gpu,
            ctx,
            solid_brush,
            width,
            height,
        }
    }

    #[inline]
    fn set_solid(&self, color: Color) {
        unsafe {
            self.solid_brush.SetColor(&color.to_d2d());
        }
    }

    pub fn clear_transparent(&self) {
        unsafe {
            self.ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
        }
    }

    pub fn fill_rect(&self, rect: RectF, color: Color) {
        self.set_solid(color);
        unsafe {
            self.ctx.FillRectangle(&rect.to_d2d(), self.solid_brush);
        }
    }

    /// Apple-style continuous corner (G2): each corner is two cubic-Bezier
    /// transition shoulders plus a circular arc, instead of a plain quarter
    /// circle whose curvature jumps 0 -> 1/r at the tangent point.
    /// `smoothing` 0.6 matches Figma's corner-smoothing equivalent of the iOS
    /// shape: the transition starts ~1.53*radius from the corner (plain
    /// rounded rect: 1.0*radius), shoulders turn 27deg each, and the middle
    /// arc radius is 0.87*radius so peak curvature is ~1.15/radius.
    /// Shoulder control lengths (a=0.70r, b=0.21r at smoothing 0.6) were fit
    /// numerically so curvature is ~0 at the straight edge and matches the
    /// arc curvature at the join. When the edge budget is too short (capsule
    /// ends, small chips) smoothing is reduced so corners never overlap.
    pub const CORNER_SMOOTHING: f32 = 0.6;

    pub fn continuous_rounded_rect_geometry(
        &self,
        rect: RectF,
        radius: f32,
        smoothing: f32,
    ) -> Option<ID2D1PathGeometry> {
        let r = radius.min(rect.w * 0.5).min(rect.h * 0.5).max(0.0);
        if r <= 0.01 || rect.w <= 0.0 || rect.h <= 0.0 {
            return None;
        }
        // Edge budget: transition may use at most half the shorter side.
        let budget = (rect.w.min(rect.h) * 0.5) / r;
        let s = smoothing
            .clamp(0.0, 1.0)
            .min(((budget - 1.0) / 0.88).max(0.0));
        let p = (1.0 + 0.88 * s) * r; // transition start distance from corner
        let arc_r = r / (1.0 + 0.25 * s);
        let theta = (45.0 * s).to_radians(); // shoulder turn angle
        let a = 1.17 * s * r; // first control length along the edge
        let b = 0.35 * s * r; // second control length along arc tangent

        // Corner-local frame: corner at origin, incoming edge along -x at
        // y=0 heading +x, outgoing edge along +y at x=0 heading +y.
        // Returns (start, c1, c2, arc_join) then arc to the mirrored join,
        // then the mirrored shoulder to the end point.
        let phi = -std::f32::consts::FRAC_PI_2 + theta;
        let join = (-arc_r + arc_r * phi.cos(), arc_r + arc_r * phi.sin());
        let tang = (-phi.sin(), phi.cos());
        let start = (-p, 0.0);
        let c1 = (start.0 + a, 0.0);
        let c2 = (join.0 - b * tang.0, join.1 - b * tang.1);
        let join2 = (-join.1, -join.0); // mirror across diagonal
        let tang2 = (tang.1, tang.0);
        let end = (0.0, p);
        let c3 = (join2.0 + b * tang2.0, join2.1 + b * tang2.1);
        let c4 = (0.0, end.1 - a);

        // Map corner-local (u,v) to each rect corner (clockwise from top-left
        // edge start). Transforms: (x0 + sx*u', y0 + sy*v') with axis swaps.
        let (l, t, rr, bb) = (rect.x, rect.y, rect.right(), rect.bottom());
        // Each entry: closure-like (origin, u_axis, v_axis)
        let corners: [((f32, f32), (f32, f32), (f32, f32)); 4] = [
            ((rr, t), (1.0, 0.0), (0.0, 1.0)),   // top-right
            ((rr, bb), (0.0, 1.0), (-1.0, 0.0)), // bottom-right
            ((l, bb), (-1.0, 0.0), (0.0, -1.0)), // bottom-left
            ((l, t), (0.0, -1.0), (1.0, 0.0)),   // top-left
        ];
        let map = |ci: usize, pt: (f32, f32)| -> Vector2 {
            let (o, ua, va) = corners[ci];
            Vector2 {
                X: o.0 + ua.0 * pt.0 + va.0 * pt.1,
                Y: o.1 + ua.1 * pt.0 + va.1 * pt.1,
            }
        };

        unsafe {
            let geo = self.gpu.d2d_factory.CreatePathGeometry().ok()?;
            let sink = geo.Open().ok()?;
            sink.BeginFigure(map(3, end), D2D1_FIGURE_BEGIN_FILLED);
            for ci in 0..4 {
                sink.AddLine(map(ci, start));
                if s > 0.01 {
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: map(ci, c1),
                        point2: map(ci, c2),
                        point3: map(ci, join),
                    });
                    sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: map(ci, join2),
                        size: D2D_SIZE_F {
                            width: arc_r,
                            height: arc_r,
                        },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: D2D1_ARC_SIZE_SMALL,
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: map(ci, c3),
                        point2: map(ci, c4),
                        point3: map(ci, end),
                    });
                } else {
                    sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: map(ci, end),
                        size: D2D_SIZE_F {
                            width: r,
                            height: r,
                        },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: D2D1_ARC_SIZE_SMALL,
                    });
                }
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close().ok()?;
            Some(geo.into())
        }
    }

    /// Exact Atoll `NotchShape.swift` contour: flush top edge with outward-flaring
    /// concave upper ears and smooth rounded lower corners.
    pub fn notch_geometry(
        &self,
        rect: RectF,
        top_r: f32,
        bottom_r: f32,
    ) -> Option<ID2D1PathGeometry> {
        if rect.w <= 1.0 || rect.h <= 1.0 {
            return None;
        }
        let t = top_r.max(0.0).min(rect.w * 0.25).min(rect.h * 0.5);
        let b = bottom_r
            .max(0.0)
            .min((rect.w - 2.0 * t) * 0.5)
            .min(rect.h - t);
        let pt = |x: f32, y: f32| Vector2 { X: x, Y: y };
        // Exact degree elevation from quadratic Bezier (p0, q, p2) to cubic Bezier.
        let quad = |p0: (f32, f32), q: (f32, f32), p2: (f32, f32)| -> D2D1_BEZIER_SEGMENT {
            D2D1_BEZIER_SEGMENT {
                point1: pt(p0.0 + (2.0 / 3.0) * (q.0 - p0.0), p0.1 + (2.0 / 3.0) * (q.1 - p0.1)),
                point2: pt(p2.0 + (2.0 / 3.0) * (q.0 - p2.0), p2.1 + (2.0 / 3.0) * (q.1 - p2.1)),
                point3: pt(p2.0, p2.1),
            }
        };
        let (l, top, rr, bb) = (rect.x, rect.y, rect.right(), rect.bottom());
        unsafe {
            let geo = self.gpu.d2d_factory.CreatePathGeometry().ok()?;
            let sink = geo.Open().ok()?;
            sink.BeginFigure(pt(l, top), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddBezier(&quad((l, top), (l + t, top), (l + t, top + t)));
            sink.AddLine(pt(l + t, bb - b));
            sink.AddBezier(&quad((l + t, bb - b), (l + t, bb), (l + t + b, bb)));
            sink.AddLine(pt(rr - t - b, bb));
            sink.AddBezier(&quad((rr - t - b, bb), (rr - t, bb), (rr - t, bb - b)));
            sink.AddLine(pt(rr - t, top + t));
            sink.AddBezier(&quad((rr - t, top + t), (rr - t, top), (rr, top)));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close().ok()?;
            Some(geo.into())
        }
    }

    pub fn fill_notch_shape(&self, rect: RectF, top_r: f32, bottom_r: f32, color: Color) {
        self.set_solid(color);
        unsafe {
            match self.notch_geometry(rect, top_r, bottom_r) {
                Some(geo) => self.ctx.FillGeometry(&geo, self.solid_brush, None),
                None => self.ctx.FillRectangle(&rect.to_d2d(), self.solid_brush),
            }
        }
    }

    pub fn stroke_notch_shape(
        &self,
        rect: RectF,
        top_r: f32,
        bottom_r: f32,
        color: Color,
        stroke_w: f32,
    ) {
        self.set_solid(color);
        unsafe {
            match self.notch_geometry(rect, top_r, bottom_r) {
                Some(geo) => self.ctx.DrawGeometry(&geo, self.solid_brush, stroke_w, None),
                None => self
                    .ctx
                    .DrawRectangle(&rect.to_d2d(), self.solid_brush, stroke_w, None),
            }
        }
    }

    /// Soft concentric radial glow (cos^2 alpha falloff) for album-art ambient lighting on pure black.
    pub fn fill_radial_glow(&self, cx: f32, cy: f32, radius: f32, color: Color) {
        if radius <= 1.0 || color.a <= 0.001 {
            return;
        }
        const LAYERS: usize = 7;
        for i in (0..LAYERS).rev() {
            let t = (i + 1) as f32 / LAYERS as f32;
            let falloff = (t * std::f32::consts::FRAC_PI_2).cos();
            let alpha = color.a * (falloff * falloff) * 0.42;
            if alpha > 0.002 {
                self.fill_circle(cx, cy, radius * t, color.with_alpha(alpha));
            }
        }
    }

    /// Atoll / macOS filled battery capsule: translucent body, proportional charge fill,
    /// centered bold dark percentage (+ mini bolt when charging), and detached terminal cap.
    pub fn draw_apple_battery_capsule(&self, rect: RectF, pct: u8, charging: bool) {
        if rect.w <= 8.0 || rect.h <= 6.0 {
            return;
        }
        let bw = (rect.w - 3.5).max(16.0);
        let bh = rect.h;
        let body = RectF::new(rect.x, rect.y, bw, bh);
        let body_r = bh * 0.34;
        self.fill_rounded_rect(body, body_r, Color::rgba(1.0, 1.0, 1.0, 0.42));

        let inset = 1.5;
        let frac = (pct as f32 / 100.0).clamp(0.0, 1.0);
        if frac > 0.0 {
            let max_fill_w = (bw - inset * 2.0).max(0.0);
            let fw = (max_fill_w * frac).max(2.0).min(max_fill_w);
            let fill_color = if charging || pct == 100 {
                Color::rgb_u8(48, 209, 88, 1.0)
            } else if pct <= 20 {
                Color::rgb_u8(255, 69, 58, 1.0)
            } else {
                Color::rgba(1.0, 1.0, 1.0, 0.96)
            };
            self.fill_rounded_rect(
                RectF::new(body.x + inset, body.y + inset, fw, (bh - inset * 2.0).max(2.0)),
                (body_r - inset * 0.5).max(1.5),
                fill_color,
            );
        }

        let ink = Color::rgba(0.0, 0.0, 0.0, 0.84);
        let label = format!("{pct}");
        if charging {
            let txt_r = RectF::new(body.x, body.y, bw - 6.0, bh);
            self.draw_text(&label, txt_r, (bh * 0.62).max(8.5), TextWeight::Bold, ink, TextAlign::Center);
            let bx = body.right() - 6.8;
            let cy = body.cy();
            self.fill_triangle((bx + 1.0, cy - 3.6), (bx - 1.6, cy + 0.5), (bx + 0.5, cy + 0.5), ink);
            self.fill_triangle((bx - 0.5, cy - 0.5), (bx + 1.6, cy - 0.5), (bx - 1.0, cy + 3.6), ink);
        } else {
            self.draw_text(&label, body, (bh * 0.62).max(8.5), TextWeight::Bold, ink, TextAlign::Center);
        }

        // Detached right battery terminal cap
        let cap_h = bh * 0.38;
        let cap = RectF::new(body.right() + 1.5, body.cy() - cap_h * 0.5, 2.0, cap_h);
        self.fill_rounded_rect(cap, 1.0, Color::rgba(1.0, 1.0, 1.0, 0.45));
    }

    pub fn fill_rounded_rect(&self, rect: RectF, radius: f32, color: Color) {
        self.set_solid(color);
        unsafe {
            if radius < 8.0 || rect.w < 24.0 || rect.h < 24.0 {
                let rr = D2D1_ROUNDED_RECT {
                    rect: rect.to_d2d(),
                    radiusX: radius,
                    radiusY: radius,
                };
                self.ctx.FillRoundedRectangle(&rr, self.solid_brush);
                return;
            }
            match self.continuous_rounded_rect_geometry(rect, radius, Self::CORNER_SMOOTHING) {
                Some(geo) => self.ctx.FillGeometry(&geo, self.solid_brush, None),
                None => self.ctx.FillRectangle(&rect.to_d2d(), self.solid_brush),
            }
        }
    }

    pub fn stroke_rounded_rect(&self, rect: RectF, radius: f32, color: Color, stroke_w: f32) {
        self.set_solid(color);
        unsafe {
            if radius < 8.0 || rect.w < 24.0 || rect.h < 24.0 {
                let rr = D2D1_ROUNDED_RECT {
                    rect: rect.to_d2d(),
                    radiusX: radius,
                    radiusY: radius,
                };
                self.ctx
                    .DrawRoundedRectangle(&rr, self.solid_brush, stroke_w, None);
                return;
            }
            match self.continuous_rounded_rect_geometry(rect, radius, Self::CORNER_SMOOTHING) {
                Some(geo) => self.ctx.DrawGeometry(&geo, self.solid_brush, stroke_w, None),
                None => self
                    .ctx
                    .DrawRectangle(&rect.to_d2d(), self.solid_brush, stroke_w, None),
            }
        }
    }

    pub fn fill_gradient_rounded_rect(
        &self,
        rect: RectF,
        radius: f32,
        top_color: Color,
        bottom_color: Color,
    ) {
        unsafe {
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: top_color.to_d2d(),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: bottom_color.to_d2d(),
                },
            ];
            let Ok(coll) = ID2D1RenderTarget::CreateGradientStopCollection(
                self.ctx,
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            ) else {
                self.fill_rounded_rect(rect, radius, top_color);
                return;
            };
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 { X: rect.x, Y: rect.y },
                endPoint: Vector2 {
                    X: rect.x,
                    Y: rect.bottom(),
                },
            };
            if let Ok(brush) = self.ctx.CreateLinearGradientBrush(&props, None, &coll) {
                match self.continuous_rounded_rect_geometry(rect, radius, Self::CORNER_SMOOTHING)
                {
                    Some(geo) => self.ctx.FillGeometry(&geo, &brush, None),
                    None => self.ctx.FillRectangle(&rect.to_d2d(), &brush),
                }
            }
        }
    }

    pub fn fill_horizontal_gradient_rounded_rect(
        &self,
        rect: RectF,
        radius: f32,
        left_color: Color,
        right_color: Color,
    ) {
        unsafe {
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: left_color.to_d2d(),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: right_color.to_d2d(),
                },
            ];
            let Ok(coll) = ID2D1RenderTarget::CreateGradientStopCollection(
                self.ctx,
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            ) else {
                self.fill_rounded_rect(rect, radius, left_color);
                return;
            };
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 { X: rect.x, Y: rect.y },
                endPoint: Vector2 {
                    X: rect.right(),
                    Y: rect.y,
                },
            };
            if let Ok(brush) = self.ctx.CreateLinearGradientBrush(&props, None, &coll) {
                match self.continuous_rounded_rect_geometry(rect, radius, Self::CORNER_SMOOTHING)
                {
                    Some(geo) => self.ctx.FillGeometry(&geo, &brush, None),
                    None => self.ctx.FillRectangle(&rect.to_d2d(), &brush),
                }
            }
        }
    }

    /// Draws a bitmap center-cropped to fill `rect` with crisp Direct2D rounded-corner clipping.
    pub fn fill_rounded_bitmap_cover(&self, rect: RectF, radius: f32, bmp: &ID2D1Bitmap1) {
        unsafe {
            let Some(geo) =
                self.continuous_rounded_rect_geometry(rect, radius, Self::CORNER_SMOOTHING)
            else {
                return;
            };
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: rect.to_d2d(),
                geometricMask: std::mem::ManuallyDrop::new(Some(geo.into())),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.ctx.PushLayer(&params, None);

            let sz = bmp.GetSize();
            let bw = sz.width.max(1.0);
            let bh = sz.height.max(1.0);
            let target_aspect = (rect.w / rect.h.max(1.0)).max(0.01);
            let bmp_aspect = bw / bh;
            let src = if bmp_aspect > target_aspect {
                let crop_w = bh * target_aspect;
                let ox = (bw - crop_w) * 0.5;
                D2D_RECT_F {
                    left: ox,
                    top: 0.0,
                    right: ox + crop_w,
                    bottom: bh,
                }
            } else {
                let crop_h = bw / target_aspect;
                let oy = (bh - crop_h) * 0.5;
                D2D_RECT_F {
                    left: 0.0,
                    top: oy,
                    right: bw,
                    bottom: oy + crop_h,
                }
            };
            let dst = rect.to_d2d();
            self.ctx.DrawBitmap(
                bmp,
                Some(&dst),
                1.0,
                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                Some(&src),
                None,
            );
            self.ctx.PopLayer();
            let mut mask = params.geometricMask;
            std::mem::ManuallyDrop::drop(&mut mask);
        }
    }

    pub fn draw_serif_text(
        &self,
        text: &str,
        rect: RectF,
        size: f32,
        weight: TextWeight,
        color: Color,
        align: TextAlign,
    ) {
        let Ok(fmt) = self
            .gpu
            .text_format_family(size, weight, align, false, true, true)
        else {
            return;
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        if wide.is_empty() {
            return;
        }
        self.set_solid(color);
        unsafe {
            self.ctx.DrawText(
                &wide,
                &fmt,
                &rect.to_d2d(),
                self.solid_brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    /// Draws left-aligned serif lyric text with smooth left-to-right karaoke highlight sweep.
    pub fn draw_serif_text_karaoke(
        &self,
        text: &str,
        rect: RectF,
        size: f32,
        weight: TextWeight,
        dim_color: Color,
        lit_color: Color,
        progress_0_1: f32,
    ) {
        let Ok(fmt) = self
            .gpu
            .text_format_family(size, weight, TextAlign::Left, false, true, true)
        else {
            return;
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        if wide.is_empty() {
            return;
        }
        unsafe {
            // Measure actual rendered text width so progress 0..1 sweeps strictly across glyphs
            let text_w = self
                .gpu
                .dwrite_factory
                .CreateTextLayout(&wide, &fmt, rect.w.max(1.0), rect.h.max(1.0))
                .ok()
                .and_then(|layout| {
                    let mut m = DWRITE_TEXT_METRICS::default();
                    layout.GetMetrics(&mut m).ok().map(|_| m.width)
                })
                .unwrap_or(rect.w)
                .clamp(1.0, rect.w);

            // Base dimmed lyric
            self.set_solid(dim_color);
            self.ctx.DrawText(
                &wide,
                &fmt,
                &rect.to_d2d(),
                self.solid_brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );

            // Highlighted karaoke sweep clipped smoothly to progress * text_w
            let lit_w = (text_w * progress_0_1.clamp(0.0, 1.0)).min(rect.w);
            if lit_w > 0.5 {
                let clip = RectF::new(rect.x, rect.y, lit_w, rect.h).to_d2d();
                self.ctx
                    .PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                self.set_solid(lit_color);
                self.ctx.DrawText(
                    &wide,
                    &fmt,
                    &rect.to_d2d(),
                    self.solid_brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                );
                self.ctx.PopAxisAlignedClip();
            }
        }
    }

    /// Draws word-timed serif karaoke lyrics with GPU-accelerated per-word sweep,
    /// subtle eased scale/lift on active syllables (zero layout reflow), and smooth horizontal scrolling.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_serif_text_karaoke_words(
        &self,
        words: &[(&str, f64, f64)],
        now_sec: f64,
        rect: RectF,
        size: f32,
        weight: TextWeight,
        dim_color: Color,
        lit_color: Color,
    ) {
        if words.is_empty() || rect.w <= 1.0 || rect.h <= 1.0 {
            return;
        }
        let Ok(fmt) = self
            .gpu
            .text_format_family(size, weight, TextAlign::Left, false, true, true)
        else {
            return;
        };

        struct MeasuredWord {
            wide: Vec<u16>,
            x: f32,
            w: f32,
            start_sec: f64,
            dur_sec: f64,
            is_space: bool,
        }

        let mut measured = Vec::with_capacity(words.len());
        let mut cursor_x = 0.0f32;
        let mut active_x = 0.0f32;

        unsafe {
            for &(text, start_sec, dur_sec) in words {
                let wide: Vec<u16> = text.encode_utf16().collect();
                if wide.is_empty() {
                    continue;
                }
                let is_space = text.trim().is_empty();
                let advance = self
                    .gpu
                    .dwrite_factory
                    .CreateTextLayout(&wide, &fmt, 4096.0, rect.h.max(1.0))
                    .ok()
                    .and_then(|layout| {
                        let mut m = DWRITE_TEXT_METRICS::default();
                        layout.GetMetrics(&mut m).ok().map(|_| {
                            if m.widthIncludingTrailingWhitespace > 0.1 {
                                m.widthIncludingTrailingWhitespace
                            } else {
                                m.width
                            }
                        })
                    })
                    .unwrap_or(size * 0.6)
                    .max(1.0);

                let dur = if is_space { 0.0 } else { dur_sec.max(0.05) };
                if now_sec > start_sec {
                    let wt = if dur > 0.0 {
                        ((now_sec - start_sec) / dur).clamp(0.0, 1.0) as f32
                    } else {
                        1.0
                    };
                    active_x = cursor_x + advance * wt;
                }
                measured.push(MeasuredWord {
                    wide,
                    x: cursor_x,
                    w: advance,
                    start_sec,
                    dur_sec: dur,
                    is_space,
                });
                cursor_x += advance;
            }

            if measured.is_empty() {
                return;
            }

            let total_w = cursor_x;
            let scroll_x = if total_w > rect.w {
                (active_x - rect.w * 0.42).clamp(0.0, total_w - rect.w)
            } else {
                0.0
            };

            // Outer clip with vertical headroom so eased lift/scale never clips ascenders
            let outer_clip = RectF::new(rect.x - 2.0, rect.y - 6.0, rect.w + 4.0, rect.h + 12.0).to_d2d();
            self.ctx
                .PushAxisAlignedClip(&outer_clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

            let mut base_transform = Matrix3x2::identity();
            self.ctx.GetTransform(&mut base_transform);

            let anchor_y = rect.y + rect.h * 0.68;

            for mw in &measured {
                let draw_x = rect.x + mw.x - scroll_x;
                if draw_x + mw.w < rect.x - 12.0 || draw_x > rect.right() + 12.0 {
                    continue;
                }
                if mw.is_space {
                    continue;
                }

                let t = if now_sec <= mw.start_sec {
                    0.0f32
                } else {
                    ((now_sec - mw.start_sec) / mw.dur_sec).clamp(0.0, 1.0) as f32
                };

                // Smooth eased lift during active syllable + 200ms gentle decay after completion
                let post_sec = now_sec - (mw.start_sec + mw.dur_sec);
                let lift = if now_sec <= mw.start_sec {
                    0.0f32
                } else if post_sec <= 0.0 {
                    let rise_dur = (mw.dur_sec * 0.35).clamp(0.06, 0.14);
                    let r = ((now_sec - mw.start_sec) / rise_dur).clamp(0.0, 1.0) as f32;
                    1.0 - (1.0 - r).powi(3)
                } else if post_sec < 0.20 {
                    let d = (post_sec / 0.20) as f32;
                    1.0 - d * d
                } else {
                    0.0f32
                };

                let has_xform = lift > 0.002;
                if has_xform {
                    let scale = 1.0 + 0.09 * lift;
                    let lift_y = -1.8 * lift;
                    let cx = draw_x + mw.w * 0.5;
                    let local = Matrix3x2 {
                        M11: scale,
                        M12: 0.0,
                        M21: 0.0,
                        M22: scale,
                        M31: cx * (1.0 - scale),
                        M32: anchor_y * (1.0 - scale) + lift_y,
                    };
                    self.ctx.SetTransform(&(local * base_transform));
                }

                let word_rect = RectF::new(draw_x, rect.y, mw.w + 8.0, rect.h).to_d2d();

                if t <= 0.001 {
                    self.set_solid(dim_color);
                    self.ctx.DrawText(
                        &mw.wide,
                        &fmt,
                        &word_rect,
                        self.solid_brush,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                    );
                } else if t >= 0.999 {
                    self.set_solid(lit_color);
                    self.ctx.DrawText(
                        &mw.wide,
                        &fmt,
                        &word_rect,
                        self.solid_brush,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                    );
                } else {
                    self.set_solid(dim_color);
                    self.ctx.DrawText(
                        &mw.wide,
                        &fmt,
                        &word_rect,
                        self.solid_brush,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                    );

                    let lit_w = mw.w * t;
                    if lit_w > 0.4 {
                        let word_clip = RectF::new(draw_x, rect.y - 6.0, lit_w, rect.h + 12.0).to_d2d();
                        self.ctx
                            .PushAxisAlignedClip(&word_clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                        self.set_solid(lit_color);
                        self.ctx.DrawText(
                            &mw.wide,
                            &fmt,
                            &word_rect,
                            self.solid_brush,
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                        );
                        self.ctx.PopAxisAlignedClip();
                    }
                }

                if has_xform {
                    self.ctx.SetTransform(&base_transform);
                }
            }

            self.ctx.PopAxisAlignedClip();
        }
    }

    pub fn fill_triangle(&self, p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), color: Color) {
        unsafe {
            let Ok(geo) = self.gpu.d2d_factory.CreatePathGeometry() else {
                return;
            };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(Vector2 { X: p0.0, Y: p0.1 }, D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(Vector2 { X: p1.0, Y: p1.1 });
            sink.AddLine(Vector2 { X: p2.0, Y: p2.1 });
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.set_solid(color);
            self.ctx.FillGeometry(&geo, self.solid_brush, None);
        }
    }

    /// Draws the short organic connector between the pill and its activity bubble.
    pub fn fill_liquid_neck(&self, left: f32, right: f32, cy: f32, half_height: f32, color: Color) {
        if right <= left || half_height <= 0.25 {
            return;
        }
        unsafe {
            let Ok(geo) = self.gpu.d2d_factory.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            let y0 = cy - half_height;
            let y1 = cy + half_height;
            sink.BeginFigure(Vector2 { X: left, Y: y0 }, D2D1_FIGURE_BEGIN_FILLED);
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: Vector2 { X: left + (right - left) * 0.45, Y: y0 },
                point2: Vector2 { X: right - (right - left) * 0.35, Y: cy - half_height * 0.45 },
                point3: Vector2 { X: right, Y: cy - half_height * 0.38 },
            });
            sink.AddLine(Vector2 { X: right, Y: cy + half_height * 0.38 });
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: Vector2 { X: right - (right - left) * 0.35, Y: cy + half_height * 0.45 },
                point2: Vector2 { X: left + (right - left) * 0.45, Y: y1 },
                point3: Vector2 { X: left, Y: y1 },
            });
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_ok() {
                self.set_solid(color);
                self.ctx.FillGeometry(&geo, self.solid_brush, None);
            }
        }
    }

    /// Draw a Phosphor-inspired glyph on a 24-unit coordinate grid, scaled to `r`.
    /// Icon shapes are original Direct2D paths inspired by the Phosphor family.
    pub fn draw_phosphor_icon(&self, kind: &str, r: RectF, color: Color, weight: PhosphorWeight) {
        if r.w <= 0.0 || r.h <= 0.0 { return; }
        let scale = (r.w.min(r.h) / 24.0).max(0.01);
        let cx = r.cx();
        let cy = r.cy();
        let p = |x: f32, y: f32| (cx + x * scale, cy + y * scale);
        let sw = 1.5 * scale;
        let muted = color.with_alpha(color.a * 0.28);
        let round_style = unsafe {
            let style_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                ..Default::default()
            };
            ID2D1Factory::CreateStrokeStyle(&self.gpu.d2d_factory, &style_props, None).ok()
        };
        let line = |this: &Self, a: (f32, f32), b: (f32, f32), c: Color| {
            this.set_solid(c);
            unsafe {
                this.ctx.DrawLine(
                    Vector2 { X: a.0, Y: a.1 },
                    Vector2 { X: b.0, Y: b.1 },
                    this.solid_brush,
                    sw,
                    round_style.as_ref(),
                );
            }
        };
        let outline_circle = |this: &Self, x: f32, y: f32, rad: f32, c: Color| {
            this.stroke_circle(cx + x * scale, cy + y * scale, rad * scale, c, sw)
        };
        let fill_circle = |this: &Self, x: f32, y: f32, rad: f32, c: Color| {
            this.fill_circle(cx + x * scale, cy + y * scale, rad * scale, c)
        };
        match kind {
            "music-notes" | "media" => {
                if weight == PhosphorWeight::Fill {
                    line(self, p(-2.0, -5.0), p(6.0, -7.0), color);
                    line(self, p(-2.0, -5.0), p(-2.0, 3.0), color);
                    line(self, p(6.0, -7.0), p(6.0, 1.0), color);
                    fill_circle(self, -4.0, 4.0, 2.6, color);
                    fill_circle(self, 4.0, 2.0, 2.6, color);
                } else {
                    line(self, p(-2.0, -5.0), p(6.0, -7.0), color);
                    line(self, p(-2.0, -5.0), p(-2.0, 3.0), color);
                    line(self, p(6.0, -7.0), p(6.0, 1.0), color);
                    outline_circle(self, -4.0, 4.0, 2.1, color);
                    outline_circle(self, 4.0, 2.0, 2.1, color);
                }
            }
            "apple-timer" => {
                // Minimal Apple Dynamic Island timer glyph: open circular arc (~290deg from 12 o'clock)
                // plus a short top tick and a clean hand pointing to ~10:30.
                let rad = 8.2 * scale;
                let a0 = -std::f32::consts::FRAC_PI_2;
                let a1 = a0 + 292.0_f32.to_radians();
                let sx = cx + rad * a0.cos();
                let sy = cy + rad * a0.sin();
                let ex = cx + rad * a1.cos();
                let ey = cy + rad * a1.sin();
                let ring_w = 2.4 * scale;
                unsafe {
                    if let Ok(geo) = self.gpu.d2d_factory.CreatePathGeometry() {
                        if let Ok(sink) = geo.Open() {
                            sink.BeginFigure(Vector2 { X: sx, Y: sy }, D2D1_FIGURE_BEGIN_HOLLOW);
                            sink.AddArc(&D2D1_ARC_SEGMENT {
                                point: Vector2 { X: ex, Y: ey },
                                size: D2D_SIZE_F { width: rad, height: rad },
                                rotationAngle: 0.0,
                                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                                arcSize: D2D1_ARC_SIZE_LARGE,
                            });
                            sink.EndFigure(D2D1_FIGURE_END_OPEN);
                            if sink.Close().is_ok() {
                                self.set_solid(color);
                                self.ctx.DrawGeometry(&geo, self.solid_brush, ring_w, round_style.as_ref());
                            }
                        }
                    }
                    // Short 12 o'clock inward notch + 10:30 hand
                    self.set_solid(color);
                    self.ctx.DrawLine(
                        Vector2 { X: cx, Y: cy - rad },
                        Vector2 { X: cx, Y: cy - rad + 2.8 * scale },
                        self.solid_brush,
                        ring_w,
                        round_style.as_ref(),
                    );
                    let hand_angle = (-135.0_f32).to_radians();
                    self.ctx.DrawLine(
                        Vector2 { X: cx, Y: cy },
                        Vector2 {
                            X: cx + 4.8 * scale * hand_angle.cos(),
                            Y: cy + 4.8 * scale * hand_angle.sin(),
                        },
                        self.solid_brush,
                        ring_w,
                        round_style.as_ref(),
                    );
                }
                fill_circle(self, 0.0, 0.0, 1.4, color);
            }
            "timer" | "focus" => {
                if weight == PhosphorWeight::Duotone {
                    fill_circle(self, 0.0, 1.0, 7.0, muted);
                } else if weight == PhosphorWeight::Fill {
                    fill_circle(self, 0.0, 1.0, 7.5, color.with_alpha(color.a * 0.45));
                }
                outline_circle(self, 0.0, 1.0, 7.0, color);
                line(self, p(-3.0, -9.0), p(3.0, -9.0), color);
                line(self, p(0.0, -9.0), p(0.0, -6.0), color);
                line(self, p(0.0, 1.0), p(0.0, -3.0), color);
                line(self, p(0.0, 1.0), p(3.0, 3.0), color);
                line(self, p(5.0, -7.0), p(7.0, -9.0), color);
            }
            "bell" | "notif" => {
                if weight != PhosphorWeight::Regular {
                    self.fill_triangle(p(-8.0, 5.0), p(-6.0, -4.0), p(0.0, -8.5), muted);
                    self.fill_triangle(p(8.0, 5.0), p(0.0, -8.5), p(6.0, -4.0), muted);
                    self.fill_triangle(p(-8.0, 5.0), p(8.0, 5.0), p(0.0, -8.5), muted);
                }
                // Symmetric bell dome + clapper
                line(self, p(-8.5, 5.0), p(8.5, 5.0), color);
                line(self, p(-8.5, 5.0), p(-6.5, 1.5), color);
                line(self, p(-6.5, 1.5), p(-5.5, -4.0), color);
                line(self, p(-5.5, -4.0), p(0.0, -8.0), color);
                line(self, p(0.0, -8.0), p(5.5, -4.0), color);
                line(self, p(5.5, -4.0), p(6.5, 1.5), color);
                line(self, p(6.5, 1.5), p(8.5, 5.0), color);
                outline_circle(self, 0.0, 7.2, 1.5, color);
            }
            "folder" | "shelf" => {
                self.stroke_rounded_rect(
                    RectF::new(cx - 10.0 * scale, cy - 6.0 * scale, 20.0 * scale, 13.0 * scale),
                    2.0 * scale,
                    color,
                    sw,
                );
                line(self, p(-10.0, -4.0), p(-2.0, -4.0), color);
                line(self, p(-2.0, -4.0), p(0.0, -2.0), color);
                if weight == PhosphorWeight::Duotone {
                    self.fill_rounded_rect(
                        RectF::new(cx - 8.0 * scale, cy - 2.0 * scale, 16.0 * scale, 7.0 * scale),
                        1.2 * scale,
                        muted,
                    );
                }
            }
            "note" => {
                self.stroke_rounded_rect(
                    RectF::new(cx - 7.0 * scale, cy - 9.0 * scale, 14.0 * scale, 18.0 * scale),
                    1.5 * scale,
                    color,
                    sw,
                );
                line(self, p(-3.0, -3.0), p(3.0, -3.0), color);
                line(self, p(-3.0, 1.0), p(3.0, 1.0), color);
                line(self, p(-3.0, 5.0), p(1.0, 5.0), color);
            }
            "sparkle" | "ai" => {
                let a = p(0.0, -10.0);
                let b = p(2.0, -2.0);
                let c = p(10.0, 0.0);
                let d = p(2.0, 2.0);
                let e = p(0.0, 10.0);
                let f = p(-2.0, 2.0);
                let g = p(-10.0, 0.0);
                let h = p(-2.0, -2.0);
                if weight == PhosphorWeight::Fill {
                    self.fill_triangle(a, b, h, color);
                    self.fill_triangle(b, c, d, color);
                    self.fill_triangle(d, e, f, color);
                    self.fill_triangle(f, g, h, color);
                } else {
                    for (u, v) in [(a, b), (b, c), (c, d), (d, e), (e, f), (f, g), (g, h), (h, a)] {
                        line(self, u, v, color);
                    }
                }
            }
            "grid-four" | "grid" => {
                for (x, y) in [(-5.0, -5.0), (5.0, -5.0), (-5.0, 5.0), (5.0, 5.0)] {
                    let rr = RectF::new(cx + (x - 3.0) * scale, cy + (y - 3.0) * scale, 6.0 * scale, 6.0 * scale);
                    if weight == PhosphorWeight::Regular {
                        self.stroke_rounded_rect(rr, 1.4 * scale, color, sw);
                    } else {
                        self.fill_rounded_rect(
                            rr,
                            1.4 * scale,
                            if weight == PhosphorWeight::Duotone && x > 0.0 { muted } else { color },
                        );
                    }
                }
            }
            "play" => self.fill_triangle(p(-5.0, -8.0), p(-5.0, 8.0), p(7.0, 0.0), color),
            "pause" => {
                self.fill_rounded_rect(RectF::new(cx - 6.0 * scale, cy - 8.0 * scale, 4.0 * scale, 16.0 * scale), 1.5 * scale, color);
                self.fill_rounded_rect(RectF::new(cx + 2.0 * scale, cy - 8.0 * scale, 4.0 * scale, 16.0 * scale), 1.5 * scale, color);
            }
            "skip-back" | "prev" => {
                self.fill_rounded_rect(RectF::new(cx - 8.0 * scale, cy - 8.0 * scale, 2.0 * scale, 16.0 * scale), scale, color);
                self.fill_triangle(p(-4.0, 0.0), p(6.0, -7.0), p(6.0, 7.0), color);
            }
            "skip-forward" | "next" => {
                self.fill_triangle(p(4.0, 0.0), p(-6.0, -7.0), p(-6.0, 7.0), color);
                self.fill_rounded_rect(RectF::new(cx + 6.0 * scale, cy - 8.0 * scale, 2.0 * scale, 16.0 * scale), scale, color);
            }
            "speaker-high" | "volume" | "speaker-slash" | "muted" => {
                let body_col = if weight == PhosphorWeight::Duotone { muted } else { color };
                self.fill_rounded_rect(RectF::new(cx - 10.0 * scale, cy - 3.0 * scale, 4.2 * scale, 6.0 * scale), 1.1 * scale, color);
                self.fill_triangle(p(-6.8, -3.0), p(0.5, -8.2), p(0.5, 8.2), body_col);
                if weight == PhosphorWeight::Duotone {
                    line(self, p(-6.8, -3.0), p(0.5, -8.2), color);
                    line(self, p(0.5, -8.2), p(0.5, 8.2), color);
                    line(self, p(0.5, 8.2), p(-6.8, 3.0), color);
                }
                if kind == "speaker-slash" || kind == "muted" {
                    line(self, p(4.0, -4.5), p(9.8, 4.5), color);
                    line(self, p(9.8, -4.5), p(4.0, 4.5), color);
                } else {
                    // Clean circular sound-wave arcs instead of pointed chevrons.
                    let origin = p(1.0, 0.0);
                    let half = 38.0_f32.to_radians();
                    for rad_u in [4.2_f32, 7.6] {
                        let rad = rad_u * scale;
                        let sx = origin.0 + rad * (-half).cos();
                        let sy = origin.1 + rad * (-half).sin();
                        let ex = origin.0 + rad * half.cos();
                        let ey = origin.1 + rad * half.sin();
                        unsafe {
                            if let Ok(geo) = self.gpu.d2d_factory.CreatePathGeometry() {
                                if let Ok(sink) = geo.Open() {
                                    sink.BeginFigure(Vector2 { X: sx, Y: sy }, D2D1_FIGURE_BEGIN_HOLLOW);
                                    sink.AddArc(&D2D1_ARC_SEGMENT {
                                        point: Vector2 { X: ex, Y: ey },
                                        size: D2D_SIZE_F { width: rad, height: rad },
                                        rotationAngle: 0.0,
                                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                                        arcSize: D2D1_ARC_SIZE_SMALL,
                                    });
                                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                                    if sink.Close().is_ok() {
                                        self.set_solid(color);
                                        self.ctx.DrawGeometry(&geo, self.solid_brush, sw, round_style.as_ref());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            "sun" => {
                if weight == PhosphorWeight::Duotone {
                    fill_circle(self, 0.0, 0.0, 4.0, muted);
                }
                outline_circle(self, 0.0, 0.0, 4.0, color);
                for (a, b) in [
                    ((0.0, -10.0), (0.0, -7.0)),
                    ((0.0, 7.0), (0.0, 10.0)),
                    ((-10.0, 0.0), (-7.0, 0.0)),
                    ((7.0, 0.0), (10.0, 0.0)),
                    ((-7.0, -7.0), (-5.0, -5.0)),
                    ((7.0, 7.0), (5.0, 5.0)),
                    ((7.0, -7.0), (5.0, -5.0)),
                    ((-7.0, 7.0), (-5.0, 5.0)),
                ] {
                    line(self, p(a.0, a.1), p(b.0, b.1), color);
                }
            }
            "lightning" => {
                self.fill_triangle(p(2.0, -10.0), p(-6.0, 1.0), p(1.0, 1.0), color);
                self.fill_triangle(p(1.0, -1.0), p(6.0, -1.0), p(-2.0, 10.0), color);
            }
            "wifi" => {
                fill_circle(self, 0.0, 6.8, 1.5, color);
                // True concentric circular arcs instead of pointed V-segments.
                let origin = p(0.0, 6.8);
                let half_span = 42.0_f32.to_radians();
                let a0 = -std::f32::consts::FRAC_PI_2 - half_span;
                let a1 = -std::f32::consts::FRAC_PI_2 + half_span;
                for rad_units in [5.0_f32, 8.8, 12.6] {
                    let rad = rad_units * scale;
                    let sx = origin.0 + rad * a0.cos();
                    let sy = origin.1 + rad * a0.sin();
                    let ex = origin.0 + rad * a1.cos();
                    let ey = origin.1 + rad * a1.sin();
                    unsafe {
                        if let Ok(geo) = self.gpu.d2d_factory.CreatePathGeometry() {
                            if let Ok(sink) = geo.Open() {
                                sink.BeginFigure(Vector2 { X: sx, Y: sy }, D2D1_FIGURE_BEGIN_HOLLOW);
                                sink.AddArc(&D2D1_ARC_SEGMENT {
                                    point: Vector2 { X: ex, Y: ey },
                                    size: D2D_SIZE_F { width: rad, height: rad },
                                    rotationAngle: 0.0,
                                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                                    arcSize: D2D1_ARC_SIZE_SMALL,
                                });
                                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                                if sink.Close().is_ok() {
                                    self.set_solid(color);
                                    self.ctx.DrawGeometry(&geo, self.solid_brush, sw, round_style.as_ref());
                                }
                            }
                        }
                    }
                }
            }
            "arrow-down" => {
                line(self, p(0.0, -7.5), p(0.0, 7.0), color);
                line(self, p(-5.5, 1.8), p(0.0, 7.5), color);
                line(self, p(5.5, 1.8), p(0.0, 7.5), color);
            }
            "battery-low" => {
                let body = RectF::new(cx - 10.0 * scale, cy - 5.5 * scale, 17.5 * scale, 11.0 * scale);
                if weight == PhosphorWeight::Duotone {
                    self.fill_rounded_rect(body.inset(1.8 * scale, 1.8 * scale), 1.4 * scale, muted);
                }
                self.stroke_rounded_rect(body, 2.6 * scale, color, sw);
                self.fill_rounded_rect(RectF::new(cx - 7.5 * scale, cy - 3.0 * scale, 3.2 * scale, 6.0 * scale), 1.0 * scale, color);
                self.fill_rounded_rect(RectF::new(cx + 8.5 * scale, cy - 2.6 * scale, 2.2 * scale, 5.2 * scale), 1.0 * scale, color);
            }
            "gear" => {
                outline_circle(self, 0.0, 0.0, 7.0, color);
                outline_circle(self, 0.0, 0.0, 2.5, color);
                for (x, y) in [(0.0, -10.0), (0.0, 10.0), (-10.0, 0.0), (10.0, 0.0)] {
                    line(self, p(x * 0.7, y * 0.7), p(x, y), color);
                }
            }
            "magnifying-glass" | "search" => {
                outline_circle(self, -2.0, -2.0, 6.0, color);
                line(self, p(2.0, 2.0), p(8.0, 8.0), color);
            }
            "x" | "close" => {
                line(self, p(-6.0, -6.0), p(6.0, 6.0), color);
                line(self, p(6.0, -6.0), p(-6.0, 6.0), color);
            }
            "check" => {
                line(self, p(-8.0, 0.0), p(-2.0, 6.0), color);
                line(self, p(-2.0, 6.0), p(9.0, -7.0), color);
            }
            _ => {}
        }
    }

    /// Regular weight tab icons centered cleanly (~16px inside 28x28 hit area).
    pub fn draw_island_tab_icon(&self, tab_id: &str, r: RectF, color: Color) {
        let kind = match tab_id {
            "media" => "music-notes",
            "focus" => "timer",
            "notif" => "bell",
            "shelf" => "folder",
            "ai" => "sparkle",
            _ => "lightning",
        };
        let glyph = 16.0_f32.min(r.w).min(r.h);
        let box_r = RectF::new(r.cx() - glyph * 0.5, r.cy() - glyph * 0.5, glyph, glyph);
        self.draw_phosphor_icon(kind, box_r, color, PhosphorWeight::Regular);
    }

    /// Clean centered vector icons (~16px) for media transport controls (prev / next / play / pause / volume / muted).
    pub fn draw_transport_icon(&self, kind: &str, r: RectF, color: Color) {
        let icon = match kind {
            "prev" => "skip-back",
            "next" => "skip-forward",
            other => other,
        };
        let glyph = match icon {
            "pause" | "play" => 15.0_f32,
            "volume" | "muted" => 17.0_f32,
            _ => 16.0_f32,
        }
        .min(r.w)
        .min(r.h);
        let box_r = RectF::new(r.cx() - glyph * 0.5, r.cy() - glyph * 0.5, glyph, glyph);
        self.draw_phosphor_icon(icon, box_r, color, PhosphorWeight::Fill);
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, r: f32, color: Color) {
        self.set_solid(color);
        unsafe {
            let el = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: r,
                radiusY: r,
            };
            self.ctx.FillEllipse(&el, self.solid_brush);
        }
    }

    pub fn stroke_circle(&self, cx: f32, cy: f32, r: f32, color: Color, stroke_w: f32) {
        self.set_solid(color);
        unsafe {
            let el = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: r,
                radiusY: r,
            };
            self.ctx.DrawEllipse(&el, self.solid_brush, stroke_w, None);
        }
    }

    pub fn draw_line(&self, x1: f32, y1: f32, x2: f32, y2: f32, color: Color, stroke_w: f32) {
        self.set_solid(color);
        unsafe {
            self.ctx.DrawLine(
                Vector2 { X: x1, Y: y1 },
                Vector2 { X: x2, Y: y2 },
                self.solid_brush,
                stroke_w,
                None,
            );
        }
    }

    /// Draws an authentic macOS Liquid Glass container with soft multi-ring elevation shadow,
    /// translucent vertical luminance gradient, specular top rim highlight, and outer hairline ring.
    pub fn draw_liquid_glass(&self, rect: RectF, radius: f32, theme: &Theme, strong: bool) {
        // Multi-layer soft ambient drop shadow
        let shadow_base = theme.glass_shadow.a;
        for (i, (dy, spread, mul)) in [
            (4.0, 5.0, 0.16),
            (2.5, 2.5, 0.24),
            (1.0, 1.0, 0.34),
        ]
        .iter()
        .enumerate()
        {
            let _ = i;
            let sr = RectF::new(
                rect.x - spread,
                rect.y + dy - spread * 0.4,
                rect.w + spread * 2.0,
                rect.h + spread * 1.4,
            );
            self.fill_rounded_rect(
                sr,
                radius + spread * 0.5,
                theme.glass_shadow.with_alpha(shadow_base * mul),
            );
        }

        // Frosted glass body with gentle top-to-bottom sheen
        let bg = if strong {
            theme.glass_bg_strong
        } else {
            theme.glass_bg
        };
        let top_c = if theme.dark {
            Color::rgba(
                (bg.r + 0.06).min(1.0),
                (bg.g + 0.06).min(1.0),
                (bg.b + 0.08).min(1.0),
                bg.a,
            )
        } else {
            Color::rgba(1.0, 1.0, 1.0, (bg.a + 0.05).min(0.97))
        };
        self.fill_gradient_rounded_rect(rect, radius, top_c, bg);

        // Specular top light catch strip
        let sheen = RectF::new(rect.x + 1.0, rect.y + 1.0, rect.w - 2.0, (rect.h * 0.42).min(24.0));
        self.fill_gradient_rounded_rect(
            sheen,
            (radius - 1.0).max(1.0),
            theme.glass_top_sheen.with_alpha(theme.glass_top_sheen.a * 0.55),
            Color::rgba(1.0, 1.0, 1.0, 0.0),
        );

        // Crisp inner glass rim + outer dark contrast hairline
        self.stroke_rounded_rect(rect.inset(0.5, 0.5), radius, theme.glass_border, 1.0);
        self.stroke_rounded_rect(rect, radius + 0.5, theme.glass_outer_ring, 0.85);
    }

    pub fn draw_text(
        &self,
        text: &str,
        rect: RectF,
        size: f32,
        weight: TextWeight,
        color: Color,
        align: TextAlign,
    ) {
        self.draw_text_ex(text, rect, size, weight, color, align, false, true);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_ex(
        &self,
        text: &str,
        rect: RectF,
        size: f32,
        weight: TextWeight,
        color: Color,
        align: TextAlign,
        wrap: bool,
        v_center: bool,
    ) {
        if text.is_empty() || rect.w <= 1.0 || rect.h <= 1.0 {
            return;
        }
        let Ok(fmt) = self.gpu.text_format(size, weight, align, wrap, v_center) else {
            return;
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        self.set_solid(color);
        unsafe {
            self.ctx.DrawText(
                &wide,
                &fmt,
                &rect.to_d2d(),
                self.solid_brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    /// Draws a GPU-cached `ID2D1Bitmap1` with high-quality cubic scaling.
    pub fn draw_bitmap(&self, bmp: &ID2D1Bitmap1, dst: RectF, opacity: f32) {
        unsafe {
            let sz = bmp.GetSize();
            let src = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: sz.width,
                bottom: sz.height,
            };
            self.ctx.DrawBitmap(
                bmp,
                Some(&dst.to_d2d()),
                opacity,
                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                Some(&src),
                None,
            );
        }
    }

    /// Draws a GPU-cached `ID2D1Bitmap1` rotated around its center (for macOS Launchpad edit jiggle).
    pub fn draw_bitmap_rotated(&self, bmp: &ID2D1Bitmap1, dst: RectF, opacity: f32, angle_deg: f32) {
        if angle_deg.abs() < 0.05 {
            self.draw_bitmap(bmp, dst, opacity);
            return;
        }
        unsafe {
            let mut prev = Matrix3x2::identity();
            self.ctx.GetTransform(&mut prev);
            let rad = angle_deg.to_radians();
            let (s, c) = rad.sin_cos();
            let cx = dst.cx();
            let cy = dst.cy();
            let rot = Matrix3x2 {
                M11: c,
                M12: s,
                M21: -s,
                M22: c,
                M31: cx - c * cx + s * cy,
                M32: cy - s * cx - c * cy,
            };
            self.ctx.SetTransform(&rot);
            self.draw_bitmap(bmp, dst, opacity);
            self.ctx.SetTransform(&prev);
        }
    }

    /// Apple SF Symbols-accurate dynamic volume icon (`speaker.wave.{1,2,3}.fill` / `speaker.slash.fill`).
    /// Draws a single seamless continuous speaker silhouette + 3-tier dynamic arcs + cutout mute slash.
    pub fn draw_apple_volume_icon(
        &self,
        r: RectF,
        pct: u8,
        muted: bool,
        color: Color,
        pulse: f32,
    ) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let scale = (r.w.min(r.h) / 24.0).max(0.01);
        let cx = r.cx();
        let cy = r.cy();
        let pt = |x: f32, y: f32| Vector2 {
            X: cx + x * scale,
            Y: cy + y * scale,
        };
        let round_style = unsafe {
            let style_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                ..Default::default()
            };
            ID2D1Factory::CreateStrokeStyle(&self.gpu.d2d_factory, &style_props, None).ok()
        };

        // Seamless Apple SF speaker silhouette (rounded rectangular rear + smooth flared cone).
        let body_color = if muted {
            color.with_alpha(color.a * 0.72)
        } else {
            color
        };
        unsafe {
            if let Ok(geo) = self.gpu.d2d_factory.CreatePathGeometry() {
                if let Ok(sink) = geo.Open() {
                    sink.BeginFigure(pt(-9.6, -2.0), D2D1_FIGURE_BEGIN_FILLED);
                    // Top-left rounded shoulder
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt(-9.6, -3.25),
                        point2: pt(-8.9, -3.7),
                        point3: pt(-7.7, -3.7),
                    });
                    // Flat top of rear cabinet into flared cone
                    sink.AddLine(pt(-5.6, -3.7));
                    sink.AddLine(pt(-1.2, -7.35));
                    // Rounded top-right horn crest
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt(-0.35, -8.05),
                        point2: pt(0.55, -7.6),
                        point3: pt(0.55, -6.45),
                    });
                    // Front vertical face of horn
                    sink.AddLine(pt(0.55, 6.45));
                    // Rounded bottom-right horn crest
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt(0.55, 7.6),
                        point2: pt(-0.35, 8.05),
                        point3: pt(-1.2, 7.35),
                    });
                    sink.AddLine(pt(-5.6, 3.7));
                    sink.AddLine(pt(-7.7, 3.7));
                    // Bottom-left rounded shoulder
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt(-8.9, 3.7),
                        point2: pt(-9.6, 3.25),
                        point3: pt(-9.6, 2.0),
                    });
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    if sink.Close().is_ok() {
                        self.set_solid(body_color);
                        self.ctx.FillGeometry(&geo, self.solid_brush, None);
                    }
                }
            }
        }

        let active_tiers: usize = if muted || pct == 0 {
            0
        } else if pct <= 33 {
            1
        } else if pct <= 66 {
            2
        } else {
            3
        };

        // Three concentric Apple SF sound waves with subtle pulse expansion
        let wave_sw = 1.75 * scale;
        let origin_x = cx + 0.7 * scale;
        let origin_y = cy;
        let tiers = [
            (3.45_f32, 34.0_f32),
            (6.15_f32, 41.0_f32),
            (8.85_f32, 45.0_f32),
        ];
        for (idx, (base_rad, half_deg)) in tiers.iter().enumerate() {
            let lit = idx < active_tiers;
            let rad = (base_rad + if lit { pulse * 0.75 * (idx as f32 * 0.35 + 0.65) } else { 0.0 }) * scale;
            let half = half_deg.to_radians();
            let sx = origin_x + rad * (-half).cos();
            let sy = origin_y + rad * (-half).sin();
            let ex = origin_x + rad * half.cos();
            let ey = origin_y + rad * half.sin();
            let arc_col = if lit {
                color
            } else if muted {
                color.with_alpha(color.a * 0.14)
            } else {
                color.with_alpha(color.a * 0.22)
            };
            unsafe {
                if let Ok(geo) = self.gpu.d2d_factory.CreatePathGeometry() {
                    if let Ok(sink) = geo.Open() {
                        sink.BeginFigure(Vector2 { X: sx, Y: sy }, D2D1_FIGURE_BEGIN_HOLLOW);
                        sink.AddArc(&D2D1_ARC_SEGMENT {
                            point: Vector2 { X: ex, Y: ey },
                            size: D2D_SIZE_F { width: rad, height: rad },
                            rotationAngle: 0.0,
                            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                            arcSize: D2D1_ARC_SIZE_SMALL,
                        });
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        if sink.Close().is_ok() {
                            self.set_solid(arc_col);
                            self.ctx.DrawGeometry(&geo, self.solid_brush, wave_sw, round_style.as_ref());
                        }
                    }
                }
            }
        }

        // Apple `speaker.slash.fill` signature dual-stroke diagonal slash with black cutout gap
        if muted {
            unsafe {
                self.set_solid(Color::rgba(0.0, 0.0, 0.0, 1.0));
                self.ctx.DrawLine(
                    pt(-8.2, -8.2),
                    pt(8.6, 8.6),
                    self.solid_brush,
                    3.6 * scale,
                    round_style.as_ref(),
                );
                self.set_solid(color);
                self.ctx.DrawLine(
                    pt(-7.8, -7.8),
                    pt(8.2, 8.2),
                    self.solid_brush,
                    1.9 * scale,
                    round_style.as_ref(),
                );
            }
        }
    }

    /// Apple SF Symbols-inspired dynamic brightness sun (`sun.min.fill` -> `sun.max.fill`).
    /// Smoothly rotates and blooms ray length with brightness percentage.
    pub fn draw_apple_brightness_icon(&self, r: RectF, pct_f: f32, color: Color) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let t = (pct_f / 100.0).clamp(0.0, 1.0);
        let scale = (r.w.min(r.h) / 24.0).max(0.01);
        let cx = r.cx();
        let cy = r.cy();
        let round_style = unsafe {
            let style_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                ..Default::default()
            };
            ID2D1Factory::CreateStrokeStyle(&self.gpu.d2d_factory, &style_props, None).ok()
        };

        // Core sun disc blooms subtly as brightness rises
        let core_r = (3.7 + t * 0.85) * scale;
        self.fill_circle(cx, cy, core_r, color);

        // 8 crisp rounded rays rotating smoothly with brightness level
        let base_rot = t * std::f32::consts::FRAC_PI_2;
        let inner_r = (6.1 + t * 0.45) * scale;
        let outer_r = (7.4 + t * 2.55) * scale;
        let ray_sw = (1.55 + t * 0.35) * scale;
        self.set_solid(color);
        for i in 0..8 {
            let ang = base_rot + (i as f32) * std::f32::consts::FRAC_PI_4;
            let (s, c) = ang.sin_cos();
            unsafe {
                self.ctx.DrawLine(
                    Vector2 {
                        X: cx + inner_r * c,
                        Y: cy + inner_r * s,
                    },
                    Vector2 {
                        X: cx + outer_r * c,
                        Y: cy + outer_r * s,
                    },
                    self.solid_brush,
                    ray_sw,
                    round_style.as_ref(),
                );
            }
        }
    }

    /// Authentic Apple Dynamic Island Timer live gauge:
    /// Amber-orange (`#FF9F0A`) smooth radial countdown progress ring, subtle dial ticks,
    /// and a live sweeping hand inside the gauge.
    pub fn draw_apple_timer_ring(
        &self,
        r: RectF,
        remain_0_1: f32,
        running: bool,
        tick_angle_rad: f32,
    ) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let cx = r.cx();
        let cy = r.cy();
        let scale = (r.w.min(r.h) / 28.0).max(0.01);
        let orange = if running {
            Color::rgb_u8(255, 159, 10, 1.0)
        } else {
            Color::rgb_u8(255, 159, 10, 0.56)
        };
        let track = Color::rgb_u8(255, 159, 10, if running { 0.22 } else { 0.14 });
        let outer_r = 11.2 * scale;
        let ring_w = 2.65 * scale;

        // Soft ambient halo behind active ring
        if running {
            self.stroke_circle(cx, cy, outer_r, Color::rgb_u8(255, 159, 10, 0.12), ring_w * 2.1);
        }
        // Main radial countdown progress ring
        self.draw_arc_ring(cx, cy, outer_r, ring_w, remain_0_1, track, orange);

        // Subtle 12-position micro dial ticks inside ring (Apple Watch / Dynamic Island Timer dial)
        let tick_r = 7.4 * scale;
        for i in 0..12 {
            let a = -std::f32::consts::FRAC_PI_2 + (i as f32) * (std::f32::consts::TAU / 12.0);
            let major = i % 3 == 0;
            let dot_r = (if major { 0.85 } else { 0.55 }) * scale;
            let alpha = if major { 0.72 } else { 0.34 };
            self.fill_circle(
                cx + tick_r * a.cos(),
                cy + tick_r * a.sin(),
                dot_r,
                orange.with_alpha(if running { alpha } else { alpha * 0.6 }),
            );
        }

        // Dynamic sweeping hand pointing along remaining arc / elapsed tick
        let round_style = unsafe {
            let style_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                ..Default::default()
            };
            ID2D1Factory::CreateStrokeStyle(&self.gpu.d2d_factory, &style_props, None).ok()
        };
        let hand_len = 5.4 * scale;
        let hand_ang = -std::f32::consts::FRAC_PI_2 + tick_angle_rad;
        unsafe {
            self.set_solid(orange);
            self.ctx.DrawLine(
                Vector2 { X: cx, Y: cy },
                Vector2 {
                    X: cx + hand_len * hand_ang.cos(),
                    Y: cy + hand_len * hand_ang.sin(),
                },
                self.solid_brush,
                1.7 * scale,
                round_style.as_ref(),
            );
        }
        // Crisp center hub
        self.fill_circle(cx, cy, 1.45 * scale, orange);
        self.fill_circle(cx, cy, 0.6 * scale, Color::rgba(0.0, 0.0, 0.0, 0.85));
    }

    /// Draws a circular progress arc (for CPU/RAM/Battery/Pomodoro gauges).
    pub fn draw_arc_ring(
        &self,
        cx: f32,
        cy: f32,
        radius: f32,
        stroke_w: f32,
        progress_0_1: f32,
        track_color: Color,
        fill_color: Color,
    ) {
        self.stroke_circle(cx, cy, radius, track_color, stroke_w);
        let p = progress_0_1.clamp(0.0, 0.999);
        if p <= 0.005 {
            return;
        }
        let start_angle = -std::f32::consts::FRAC_PI_2;
        let end_angle = start_angle + p * std::f32::consts::TAU;
        let sx = cx + radius * start_angle.cos();
        let sy = cy + radius * start_angle.sin();
        let ex = cx + radius * end_angle.cos();
        let ey = cy + radius * end_angle.sin();

        unsafe {
            let Ok(geo) = self.gpu.d2d_factory.CreatePathGeometry() else {
                return;
            };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(Vector2 { X: sx, Y: sy }, D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: Vector2 { X: ex, Y: ey },
                size: D2D_SIZE_F {
                    width: radius,
                    height: radius,
                },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if p > 0.5 {
                    D2D1_ARC_SIZE_LARGE
                } else {
                    D2D1_ARC_SIZE_SMALL
                },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();

            let style_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                ..Default::default()
            };
            let stroke_style =
                ID2D1Factory::CreateStrokeStyle(&self.gpu.d2d_factory, &style_props, None).ok();
            self.set_solid(fill_color);
            self.ctx
                .DrawGeometry(&geo, self.solid_brush, stroke_w, stroke_style.as_ref());
        }
    }

    // ---------- Built-in Crisp Vector macOS Dock & Shell Icons ----------

    pub fn draw_finder_icon(&self, r: RectF) {
        let rad = r.w * 0.22;
        self.fill_gradient_rounded_rect(
            r,
            rad,
            Color::rgb_u8(72, 184, 255, 1.0),
            Color::rgb_u8(20, 115, 230, 1.0),
        );
        // Right light-blue face half
        let right_half = RectF::new(r.x + r.w * 0.50, r.y + r.h * 0.02, r.w * 0.48, r.h * 0.96);
        self.fill_gradient_rounded_rect(
            right_half,
            rad * 0.9,
            Color::rgb_u8(244, 250, 255, 1.0),
            Color::rgb_u8(204, 228, 255, 1.0),
        );
        let dark = Color::rgb_u8(13, 61, 122, 1.0);
        // Eyes
        self.fill_rounded_rect(
            RectF::new(r.x + r.w * 0.28, r.y + r.h * 0.30, r.w * 0.065, r.h * 0.14),
            r.w * 0.03,
            dark,
        );
        self.fill_rounded_rect(
            RectF::new(r.x + r.w * 0.65, r.y + r.h * 0.30, r.w * 0.065, r.h * 0.14),
            r.w * 0.03,
            dark,
        );
        // Smile line
        self.draw_line(
            r.x + r.w * 0.27,
            r.y + r.h * 0.68,
            r.x + r.w * 0.50,
            r.y + r.h * 0.75,
            dark,
            (r.w * 0.052).max(1.8),
        );
        self.draw_line(
            r.x + r.w * 0.50,
            r.y + r.h * 0.75,
            r.x + r.w * 0.73,
            r.y + r.h * 0.68,
            dark,
            (r.w * 0.052).max(1.8),
        );
    }

    pub fn draw_launchpad_icon(&self, r: RectF) {
        let rad = r.w * 0.22;
        self.fill_gradient_rounded_rect(
            r,
            rad,
            Color::rgb_u8(62, 68, 86, 1.0),
            Color::rgb_u8(28, 31, 42, 1.0),
        );
        let colors = [
            Color::rgb_u8(255, 95, 87, 1.0),
            Color::rgb_u8(255, 189, 46, 1.0),
            Color::rgb_u8(40, 200, 64, 1.0),
            Color::rgb_u8(50, 173, 230, 1.0),
            Color::rgb_u8(0, 122, 255, 1.0),
            Color::rgb_u8(175, 82, 222, 1.0),
            Color::rgb_u8(255, 45, 85, 1.0),
            Color::rgb_u8(255, 149, 0, 1.0),
            Color::rgb_u8(48, 209, 88, 1.0),
        ];
        let tile = r.w * 0.18;
        let gap = r.w * 0.07;
        let start_x = r.x + r.w * 0.16;
        let start_y = r.y + r.h * 0.16;
        for idx in 0..9 {
            let row = (idx / 3) as f32;
            let col = (idx % 3) as f32;
            self.fill_rounded_rect(
                RectF::new(
                    start_x + col * (tile + gap),
                    start_y + row * (tile + gap),
                    tile,
                    tile,
                ),
                tile * 0.26,
                colors[idx],
            );
        }
    }

    pub fn draw_downloads_icon(&self, r: RectF) {
        let rad = r.w * 0.20;
        // Folder back tab
        self.fill_rounded_rect(
            RectF::new(r.x + r.w * 0.06, r.y + r.h * 0.14, r.w * 0.42, r.h * 0.28),
            rad * 0.6,
            Color::rgb_u8(124, 212, 255, 1.0),
        );
        // Folder front body
        self.fill_gradient_rounded_rect(
            RectF::new(r.x + r.w * 0.06, r.y + r.h * 0.24, r.w * 0.88, r.h * 0.66),
            rad * 0.75,
            Color::rgb_u8(92, 197, 255, 1.0),
            Color::rgb_u8(27, 127, 224, 1.0),
        );
        self.fill_circle(r.cx(), r.y + r.h * 0.58, r.w * 0.19, Color::rgba(1.0, 1.0, 1.0, 0.24));
        let white = Color::rgba(1.0, 1.0, 1.0, 0.96);
        let sw = (r.w * 0.05).max(1.8);
        self.draw_line(r.cx(), r.y + r.h * 0.47, r.cx(), r.y + r.h * 0.68, white, sw);
        self.draw_line(r.cx() - r.w * 0.09, r.y + r.h * 0.60, r.cx(), r.y + r.h * 0.69, white, sw);
        self.draw_line(r.cx() + r.w * 0.09, r.y + r.h * 0.60, r.cx(), r.y + r.h * 0.69, white, sw);
    }

    pub fn draw_trash_icon(&self, r: RectF, has_items: bool) {
        let rad = r.w * 0.22;
        self.fill_gradient_rounded_rect(
            r,
            rad,
            Color::rgb_u8(232, 236, 244, 0.95),
            Color::rgb_u8(176, 184, 198, 0.95),
        );
        let body = RectF::new(r.x + r.w * 0.24, r.y + r.h * 0.28, r.w * 0.52, r.h * 0.56);
        self.fill_rounded_rect(body, r.w * 0.08, Color::rgb_u8(110, 118, 132, 0.88));
        // Lid
        self.fill_rounded_rect(
            RectF::new(r.x + r.w * 0.20, r.y + r.h * 0.19, r.w * 0.60, r.h * 0.08),
            r.w * 0.04,
            Color::rgb_u8(88, 96, 110, 0.95),
        );
        if has_items {
            self.fill_circle(r.cx() - r.w * 0.08, r.y + r.h * 0.36, r.w * 0.10, Color::rgba(1.0, 1.0, 1.0, 0.92));
            self.fill_circle(r.cx() + r.w * 0.09, r.y + r.h * 0.39, r.w * 0.09, Color::rgb_u8(230, 238, 250, 0.92));
        }
        // Rib lines
        for f in [0.36, 0.50, 0.64] {
            self.draw_line(
                r.x + r.w * f,
                r.y + r.h * 0.38,
                r.x + r.w * f,
                r.y + r.h * 0.76,
                Color::rgba(1.0, 1.0, 1.0, 0.42),
                (r.w * 0.032).max(1.2),
            );
        }
    }

    pub fn draw_settings_icon(&self, r: RectF) {
        let rad = r.w * 0.22;
        self.fill_gradient_rounded_rect(
            r,
            rad,
            Color::rgb_u8(226, 232, 240, 1.0),
            Color::rgb_u8(142, 152, 168, 1.0),
        );
        self.stroke_circle(r.cx(), r.cy(), r.w * 0.26, Color::rgb_u8(62, 70, 84, 1.0), (r.w * 0.09).max(2.5));
        self.fill_circle(r.cx(), r.cy(), r.w * 0.12, Color::rgb_u8(240, 244, 250, 1.0));
        self.stroke_circle(r.cx(), r.cy(), r.w * 0.12, Color::rgb_u8(62, 70, 84, 0.85), (r.w * 0.03).max(1.2));
    }

    pub fn draw_macdesk_logo(&self, cx: f32, cy: f32, size: f32, color: Color) {
        let r = size * 0.42;
        self.stroke_circle(cx, cy, r, color, 1.6);
        self.fill_circle(cx - r * 0.35, cy - r * 0.2, r * 0.22, color);
        self.fill_circle(cx + r * 0.35, cy + r * 0.2, r * 0.22, color);
    }

    pub fn draw_control_center_glyph(&self, cx: f32, cy: f32, color: Color) {
        // Two macOS mini toggle pills stacked
        let pill1 = RectF::new(cx - 7.5, cy - 6.0, 15.0, 5.2);
        let pill2 = RectF::new(cx - 7.5, cy + 1.0, 15.0, 5.2);
        self.stroke_rounded_rect(pill1, 2.6, color, 1.2);
        self.fill_circle(pill1.right() - 2.8, pill1.cy(), 2.2, color);
        self.fill_rounded_rect(pill2, 2.6, color.with_alpha(0.32));
        self.stroke_rounded_rect(pill2, 2.6, color, 1.2);
        self.fill_circle(pill2.x + 2.8, pill2.cy(), 2.2, color);
    }
}
