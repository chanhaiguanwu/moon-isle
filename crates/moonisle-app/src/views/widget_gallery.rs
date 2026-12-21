use crate::actions::AppAction;
use crate::views::widgets::render_widget_card;
use moonisle_core::config::WidgetItemConfig;
use moonisle_core::state::AppSnapshot;
use moonisle_gfx::canvas::{GlassCanvas, RectF};
use moonisle_gfx::device::{GpuDevice, TextAlign, TextWeight};
use moonisle_gfx::surface::{ComposedWindow, MouseButton, WindowEvent, WindowSpec};
use moonisle_gfx::theme::{Color, Theme};
use moonisle_gfx::widgets_ui::draw_pill_button;
use std::time::Instant;

struct GalleryEntry {
    kind: &'static str,
    name: &'static str,
    desc: &'static str,
    default_size: &'static str,
    default_title: &'static str,
    default_subtitle: &'static str,
    badge_color: Color,
}

const GALLERY: &[GalleryEntry] = &[
    GalleryEntry {
        kind: "clock",
        name: "数字时钟",
        desc: "大字号 macOS 时钟与星期显示",
        default_size: "small",
        default_title: "时钟",
        default_subtitle: "",
        badge_color: Color::rgb_u8(0, 122, 255, 1.0),
    },
    GalleryEntry {
        kind: "calendar",
        name: "农历日历",
        desc: "经典红顶日历 + 中国农历与节庆",
        default_size: "small",
        default_title: "农历日历",
        default_subtitle: "",
        badge_color: Color::rgb_u8(255, 59, 48, 1.0),
    },
    GalleryEntry {
        kind: "stats",
        name: "性能监测环",
        desc: "CPU / 内存 / 实时下行网速 GPU 环形仪表",
        default_size: "wide",
        default_title: "系统性能",
        default_subtitle: "",
        badge_color: Color::rgb_u8(52, 199, 89, 1.0),
    },
    GalleryEntry {
        kind: "media",
        name: "媒体播放卡",
        desc: "实时同步 SMTC 曲目并支持桌面切歌",
        default_size: "wide",
        default_title: "正在播放",
        default_subtitle: "",
        badge_color: Color::rgb_u8(255, 45, 85, 1.0),
    },
    GalleryEntry {
        kind: "ai_quota",
        name: "AI 额度监控",
        desc: "实时展示本机 Claude / Codex / AGY 额度与费用",
        default_size: "wide",
        default_title: "AI 额度监控",
        default_subtitle: "",
        badge_color: Color::rgb_u8(175, 82, 222, 1.0),
    },
    GalleryEntry {
        kind: "countdown",
        name: "倒数日",
        desc: "重要目标日期倒计时卡片",
        default_size: "small",
        default_title: "2027 元旦",
        default_subtitle: "2027-01-01",
        badge_color: Color::rgb_u8(255, 149, 0, 1.0),
    },
    GalleryEntry {
        kind: "todo",
        name: "待办清单",
        desc: "可直接在桌面上勾选完成的待办事项卡",
        default_size: "wide",
        default_title: "今日待办",
        default_subtitle: "检查今日 AI 任务进度\n完成核心功能验收\n起身活动 5 分钟",
        badge_color: Color::rgb_u8(48, 209, 88, 1.0),
    },
    GalleryEntry {
        kind: "note",
        name: "备忘录",
        desc: "经典黄顶 macOS 桌面便签卡片",
        default_size: "wide",
        default_title: "桌面备忘录",
        default_subtitle: "随时记录灵感与常用命令\n双击小组件栏「编辑」自由排版",
        badge_color: Color::rgb_u8(245, 194, 48, 1.0),
    },
    GalleryEntry {
        kind: "weather",
        name: "天气卡片",
        desc: "极简天空蓝桌面天气卡片",
        default_size: "small",
        default_title: "北京",
        default_subtitle: "",
        badge_color: Color::rgb_u8(50, 173, 230, 1.0),
    },
];

#[derive(Clone)]
enum GalHit {
    Close,
    Select(usize),
    SetSize(&'static str),
    AddNow,
}

/// Native GPU-Rendered Liquid-Glass Widget Gallery ("小组件库"):
/// Browse all 9 widget types with live real-time Direct2D preview, pick 1×1 or 2×1 size,
/// and click「+ 添加到桌面」to customize your Desktop Widget Deck instantly.
pub struct WidgetGalleryView {
    pub win: ComposedWindow,
    pub open: bool,
    pub opened_at: Option<Instant>,
    selected: usize,
    chosen_size: String,
    hits: Vec<(RectF, GalHit)>,
    hover_pos: Option<(f32, f32)>,
    dragging: bool,
    drag_offset: (f32, f32),
    pub dirty: bool,
}

impl WidgetGalleryView {
    const W: i32 = 660;
    const H: i32 = 468;

    pub fn new(screen_w: i32, screen_h: i32) -> anyhow::Result<Self> {
        let win = ComposedWindow::new(
            "MacDesk 小组件库",
            WindowSpec {
                x: (screen_w - Self::W) / 2,
                y: (screen_h - Self::H) / 2,
                width: Self::W,
                height: Self::H,
                topmost: true,
                no_activate: false,
                accept_drops: false,
                desktop_layer: false,
            },
        )?;
        Ok(Self {
            win,
            open: false,
            opened_at: None,
            selected: 0,
            chosen_size: "small".into(),
            hits: Vec::new(),
            hover_pos: None,
            dragging: false,
            drag_offset: (0.0, 0.0),
            dirty: false,
        })
    }

    pub fn open_gallery(&mut self) {
        self.open = true;
        self.opened_at = Some(Instant::now());
        self.chosen_size = GALLERY[self.selected].default_size.into();
        self.dirty = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.opened_at = None;
        self.dragging = false;
        self.win.hide_and_release();
        self.dirty = false;
    }

    pub fn contains_screen_point(&self, gx_phys: i32, gy_phys: i32) -> bool {
        if !self.open {
            return false;
        }
        let scale = self.win.dpi_scale.max(0.5);
        let pw = (Self::W as f32 * scale).round() as i32;
        let ph = (Self::H as f32 * scale).round() as i32;
        gx_phys >= self.win.x
            && gx_phys <= self.win.x + pw
            && gy_phys >= self.win.y
            && gy_phys <= self.win.y + ph
    }

    pub fn handle_events(&mut self, actions: &mut Vec<AppAction>) {
        for ev in self.win.drain_events() {
            match ev {
                WindowEvent::CloseRequested | WindowEvent::KeyDown { vk: 0x1B } => self.close(),
                WindowEvent::PointerMove { x, y } => {
                    self.hover_pos = Some((x, y));
                    if self.dragging {
                        let (gx, gy) = moonisle_win32::windows::get_cursor_pos();
                        let nx = gx - (self.drag_offset.0 * self.win.dpi_scale).round() as i32;
                        let ny = gy - (self.drag_offset.1 * self.win.dpi_scale).round() as i32;
                        self.win.set_bounds(nx, ny, Self::W, Self::H);
                    } else {
                        self.dirty = true;
                    }
                }
                WindowEvent::PointerUp {
                    button: MouseButton::Left,
                    ..
                } => self.dragging = false,
                WindowEvent::PointerDown {
                    x,
                    y,
                    button: MouseButton::Left,
                } => {
                    if let Some((_, hit)) = self.hits.iter().find(|(r, _)| r.contains(x, y)).cloned()
                    {
                        match hit {
                            GalHit::Close => self.close(),
                            GalHit::Select(idx) => {
                                self.selected = idx;
                                self.chosen_size = GALLERY[idx].default_size.into();
                                self.dirty = true;
                            }
                            GalHit::SetSize(sz) => {
                                self.chosen_size = sz.into();
                                self.dirty = true;
                            }
                            GalHit::AddNow => {
                                let g = &GALLERY[self.selected];
                                actions.push(AppAction::WidgetAdd {
                                    kind: g.kind.into(),
                                    size: self.chosen_size.clone(),
                                    title: g.default_title.into(),
                                    subtitle: g.default_subtitle.into(),
                                });
                                self.close();
                            }
                        }
                    } else if y <= 46.0 {
                        self.dragging = true;
                        self.drag_offset = (x, y);
                    }
                }
                _ => {}
            }
        }
    }

    pub fn render(&mut self, gpu: &GpuDevice, snap: &AppSnapshot, theme: &Theme) {
        if !self.open {
            self.win.hide_and_release();
            self.dirty = false;
            return;
        }
        if self.opened_at.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(120)) {
            self.win.bring_to_front();
        } else {
            self.win.show();
        }

        let sel = self.selected;
        let chosen_size = self.chosen_size.clone();
        let hover_pos = self.hover_pos;
        let mut hits = Vec::new();

        let _ = self.win.render(gpu, |c: &mut GlassCanvas<'_>| {
            let root = RectF::new(8.0, 8.0, Self::W as f32 - 16.0, Self::H as f32 - 16.0);
            c.draw_liquid_glass(root, 22.0, theme, true);

            // Sidebar (9 widget categories)
            let sb = RectF::new(root.x, root.y, 192.0, root.h);
            c.fill_rounded_rect(sb, 22.0, theme.surface_card);
            c.draw_line(sb.right(), root.y + 8.0, sb.right(), root.bottom() - 8.0, theme.glass_divider, 0.8);

            let close_r = RectF::new(sb.x + 14.0, sb.y + 14.0, 14.0, 14.0);
            c.fill_circle(close_r.cx(), close_r.cy(), 6.0, theme.danger);
            hits.push((close_r.inset(-4.0, -4.0), GalHit::Close));
            c.draw_text("小组件库", RectF::new(sb.x + 40.0, sb.y + 10.0, 130.0, 22.0), 14.0, TextWeight::Bold, theme.text, TextAlign::Left);

            for (idx, g) in GALLERY.iter().enumerate() {
                let row = RectF::new(sb.x + 10.0, sb.y + 46.0 + idx as f32 * 43.0, sb.w - 20.0, 36.0);
                let active = idx == sel;
                let hov = hover_pos.is_some_and(|(x, y)| row.contains(x, y));
                if active {
                    c.fill_rounded_rect(row, 10.0, theme.accent);
                } else if hov {
                    c.fill_rounded_rect(row, 10.0, theme.glass_hover);
                }
                c.fill_circle(
                    row.x + 16.0,
                    row.cy(),
                    6.0,
                    if active { Color::rgba(1.0, 1.0, 1.0, 0.92) } else { g.badge_color },
                );
                c.draw_text(
                    g.name,
                    RectF::new(row.x + 30.0, row.y, 100.0, row.h),
                    12.5,
                    if active { TextWeight::SemiBold } else { TextWeight::Medium },
                    if active { Color::rgba(1.0, 1.0, 1.0, 0.98) } else { theme.text },
                    TextAlign::Left,
                );
                let tag = if g.default_size == "wide" { "2×1" } else { "1×1" };
                c.draw_text(
                    tag,
                    RectF::new(row.right() - 36.0, row.y, 28.0, row.h),
                    10.0,
                    TextWeight::SemiBold,
                    if active { Color::rgba(1.0, 1.0, 1.0, 0.85) } else { theme.text_tertiary },
                    TextAlign::Right,
                );
                hits.push((row, GalHit::Select(idx)));
            }

            // Right Live Showcase Stage + Explicit Top-Right Close '×' Button
            let g = &GALLERY[sel];
            let main = RectF::new(sb.right() + 20.0, root.y + 18.0, root.w - sb.w - 40.0, root.h - 36.0);
            c.draw_text(g.name, RectF::new(main.x, main.y, main.w - 40.0, 24.0), 18.0, TextWeight::Bold, theme.text, TextAlign::Left);
            let cls_btn = RectF::new(main.right() - 28.0, main.y, 28.0, 28.0);
            let hov_cls = hover_pos.is_some_and(|(x, y)| cls_btn.contains(x, y));
            c.fill_rounded_rect(cls_btn, 8.0, if hov_cls { theme.danger } else { theme.surface_card });
            c.draw_text("×", cls_btn, 16.0, TextWeight::SemiBold, if hov_cls { Color::rgba(1.0, 1.0, 1.0, 0.98) } else { theme.text }, TextAlign::Center);
            hits.push((cls_btn, GalHit::Close));
            c.draw_text(g.desc, RectF::new(main.x, main.y + 26.0, main.w, 18.0), 12.0, TextWeight::Normal, theme.text_muted, TextAlign::Left);

            // Wallpaper Showcase Stage Backdrop
            let stage = RectF::new(main.x, main.y + 56.0, main.w, 224.0);
            c.fill_gradient_rounded_rect(
                stage,
                18.0,
                Color::rgb_u8(15, 36, 86, 1.0),
                Color::rgb_u8(28, 110, 196, 1.0),
            );
            let pw = if chosen_size == "wide" { 318.0 } else { 156.0 };
            let ph = if chosen_size == "wide" { 126.0 } else { 142.0 };
            let pv_rect = RectF::new(stage.cx() - pw * 0.5, stage.cy() - ph * 0.5, pw, ph);
            let demo_item = WidgetItemConfig {
                id: "preview".into(),
                kind: g.kind.into(),
                size: chosen_size.clone(),
                title: g.default_title.into(),
                subtitle: g.default_subtitle.into(),
                checked_mask: 1,
            };
            let mut dummy_hits = Vec::new();
            render_widget_card(c, &demo_item, pv_rect, snap, theme, true, &mut dummy_hits);

            // Size Selector: 小号 1×1 | 宽幅 2×1
            let sy = stage.bottom() + 22.0;
            c.draw_text("卡片尺寸", RectF::new(main.x, sy, 80.0, 30.0), 13.0, TextWeight::SemiBold, theme.text, TextAlign::Left);
            let s1 = RectF::new(main.x + 86.0, sy, 100.0, 30.0);
            let s2 = RectF::new(main.x + 194.0, sy, 100.0, 30.0);
            draw_pill_button(c, s1, "小号 1×1", chosen_size == "small", hover_pos.is_some_and(|(x, y)| s1.contains(x, y)), theme);
            draw_pill_button(c, s2, "宽幅 2×1", chosen_size == "wide", hover_pos.is_some_and(|(x, y)| s2.contains(x, y)), theme);
            hits.push((s1, GalHit::SetSize("small")));
            hits.push((s2, GalHit::SetSize("wide")));

            // Primary Add Button
            let add_btn = RectF::new(main.x, main.bottom() - 42.0, main.w, 40.0);
            c.fill_rounded_rect(add_btn, 14.0, theme.accent);
            c.draw_text(
                &format!("+ 添加「{}」到桌面", g.name),
                add_btn,
                14.0,
                TextWeight::Bold,
                Color::rgba(1.0, 1.0, 1.0, 0.98),
                TextAlign::Center,
            );
            hits.push((add_btn, GalHit::AddNow));
        });

        self.hits = hits;
        self.dirty = false;
    }
}
