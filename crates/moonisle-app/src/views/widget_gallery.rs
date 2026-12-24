use crate::actions::AppAction;
use crate::views::widgets::render_widget_card;
use moonisle_core::config::{MacDeskConfig, WidgetItemConfig};
use moonisle_core::state::AppSnapshot;
use moonisle_gfx::canvas::{GlassCanvas, LiquidGlassStyle, RectF};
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
        desc: "macOS 26 液态玻璃数字时钟与星期显示",
        default_size: "small",
        default_title: "时钟",
        default_subtitle: "",
        badge_color: Color::rgb_u8(0, 122, 255, 1.0),
    },
    GalleryEntry {
        kind: "analog_clock",
        name: "玻璃表盘",
        desc: "通透澄澈的经典模拟指针时钟",
        default_size: "small",
        default_title: "表盘",
        default_subtitle: "",
        badge_color: Color::rgb_u8(94, 92, 230, 1.0),
    },
    GalleryEntry {
        kind: "calendar",
        name: "农历日历",
        desc: "红顶玻璃日历 + 中国农历与完整月历视图",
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
        desc: "实时展示本机 Claude / Codex / AGY 额度",
        default_size: "wide",
        default_title: "AI 额度监控",
        default_subtitle: "",
        badge_color: Color::rgb_u8(175, 82, 222, 1.0),
    },
    GalleryEntry {
        kind: "countdown",
        name: "倒数日",
        desc: "自定义名称与目标日期（YYYY-MM-DD）",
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
        desc: "黄顶玻璃桌面便签卡片，支持多行编辑",
        default_size: "wide",
        default_title: "桌面备忘录",
        default_subtitle: "随时记录灵感与常用命令\n右键卡片即可直接编辑文字与材质",
        badge_color: Color::rgb_u8(245, 194, 48, 1.0),
    },
    GalleryEntry {
        kind: "weather",
        name: "天气卡片",
        desc: "极简天空蓝液态玻璃天气卡片",
        default_size: "small",
        default_title: "北京",
        default_subtitle: "空气良 · 适宜外出",
        badge_color: Color::rgb_u8(50, 173, 230, 1.0),
    },
];

const ACCENTS: &[(&str, Color)] = &[
    ("blue", Color::rgb_u8(10, 132, 255, 1.0)),
    ("purple", Color::rgb_u8(191, 90, 242, 1.0)),
    ("orange", Color::rgb_u8(255, 159, 10, 1.0)),
    ("green", Color::rgb_u8(48, 209, 88, 1.0)),
    ("pink", Color::rgb_u8(255, 55, 95, 1.0)),
    ("mono", Color::rgb_u8(210, 214, 224, 1.0)),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditField {
    Title,
    Subtitle,
}

#[derive(Clone)]
enum GalHit {
    Close,
    Select(usize),
    SetSize(&'static str),
    SetGlass(Option<&'static str>),
    SetOpacity(Option<f32>),
    SetAccent(Option<&'static str>),
    FocusField(EditField),
    ToggleLock,
    SwitchToGallery,
    DeleteCurrent,
    AddNow,
}

/// Dual-Mode macOS 26 Liquid Glass Widget Gallery & Live Widget Inspector:
/// - Gallery mode: browse all 10 widget types with live preview, pick 1×1 / 2×1 / 2×2, glass material & accent.
/// - Inspector mode: live-edit any desktop widget's title/content/date inline, size, glass style, opacity, accent & lock.
pub struct WidgetGalleryView {
    pub win: ComposedWindow,
    pub open: bool,
    pub opened_at: Option<Instant>,
    selected: usize,
    chosen_size: String,
    chosen_glass: Option<String>,
    chosen_accent: Option<String>,
    editing_item: Option<WidgetItemConfig>,
    focused_field: Option<EditField>,
    hits: Vec<(RectF, GalHit)>,
    hover_pos: Option<(f32, f32)>,
    dragging: bool,
    drag_offset: (f32, f32),
    pub dirty: bool,
}

impl WidgetGalleryView {
    const W: i32 = 700;
    const H: i32 = 524;

    pub fn new(screen_w: i32, screen_h: i32) -> anyhow::Result<Self> {
        let win = ComposedWindow::new(
            "月屿小组件库与编辑",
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
            chosen_glass: None,
            chosen_accent: None,
            editing_item: None,
            focused_field: None,
            hits: Vec::new(),
            hover_pos: None,
            dragging: false,
            drag_offset: (0.0, 0.0),
            dirty: false,
        })
    }

    pub fn open_gallery(&mut self) {
        self.open = true;
        self.editing_item = None;
        self.focused_field = None;
        self.opened_at = Some(Instant::now());
        self.chosen_size = GALLERY[self.selected].default_size.into();
        self.chosen_glass = None;
        self.chosen_accent = None;
        self.dirty = true;
    }

    pub fn open_inspector(&mut self, item: WidgetItemConfig) {
        self.open = true;
        self.editing_item = Some(item);
        self.focused_field = None;
        self.opened_at = Some(Instant::now());
        self.dirty = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.opened_at = None;
        self.dragging = false;
        self.focused_field = None;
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
                WindowEvent::CloseRequested => self.close(),
                WindowEvent::KeyDown { vk: 0x1B } => {
                    if self.focused_field.is_some() {
                        self.focused_field = None;
                        self.dirty = true;
                    } else {
                        self.close();
                    }
                }
                WindowEvent::KeyDown { vk: 0x09 } if self.editing_item.is_some() => {
                    self.focused_field = match self.focused_field {
                        Some(EditField::Title) => Some(EditField::Subtitle),
                        _ => Some(EditField::Title),
                    };
                    self.dirty = true;
                }
                WindowEvent::KeyDown { vk: 0x08 } if self.focused_field.is_some() => {
                    if let Some(ref mut item) = self.editing_item {
                        match self.focused_field {
                            Some(EditField::Title) => {
                                item.title.pop();
                            }
                            Some(EditField::Subtitle) => {
                                item.subtitle.pop();
                            }
                            None => {}
                        }
                        actions.push(AppAction::WidgetUpdate(item.clone()));
                        self.dirty = true;
                    }
                }
                WindowEvent::KeyDown { vk: 0x0D } if self.focused_field == Some(EditField::Subtitle) => {
                    if let Some(ref mut item) = self.editing_item {
                        item.subtitle.push('\n');
                        actions.push(AppAction::WidgetUpdate(item.clone()));
                        self.dirty = true;
                    }
                }
                WindowEvent::Char { ch } if self.focused_field.is_some() && !ch.is_control() => {
                    if let Some(ref mut item) = self.editing_item {
                        match self.focused_field {
                            Some(EditField::Title) => item.title.push(ch),
                            Some(EditField::Subtitle) => item.subtitle.push(ch),
                            None => {}
                        }
                        actions.push(AppAction::WidgetUpdate(item.clone()));
                        self.dirty = true;
                    }
                }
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
                                self.editing_item = None;
                                self.focused_field = None;
                                self.selected = idx;
                                self.chosen_size = GALLERY[idx].default_size.into();
                                self.dirty = true;
                            }
                            GalHit::SetSize(sz) => {
                                if let Some(ref mut item) = self.editing_item {
                                    item.size = sz.into();
                                    actions.push(AppAction::WidgetUpdate(item.clone()));
                                } else {
                                    self.chosen_size = sz.into();
                                }
                                self.dirty = true;
                            }
                            GalHit::SetGlass(g) => {
                                if let Some(ref mut item) = self.editing_item {
                                    item.glass_style = g.map(str::to_owned);
                                    actions.push(AppAction::WidgetUpdate(item.clone()));
                                } else {
                                    self.chosen_glass = g.map(str::to_owned);
                                }
                                self.dirty = true;
                            }
                            GalHit::SetOpacity(op) => {
                                if let Some(ref mut item) = self.editing_item {
                                    item.opacity = op;
                                    actions.push(AppAction::WidgetUpdate(item.clone()));
                                }
                                self.dirty = true;
                            }
                            GalHit::SetAccent(acc) => {
                                if let Some(ref mut item) = self.editing_item {
                                    item.accent = acc.map(str::to_owned);
                                    actions.push(AppAction::WidgetUpdate(item.clone()));
                                } else {
                                    self.chosen_accent = acc.map(str::to_owned);
                                }
                                self.dirty = true;
                            }
                            GalHit::FocusField(f) => {
                                self.focused_field = Some(f);
                                self.win.focus_for_input();
                                self.dirty = true;
                            }
                            GalHit::ToggleLock => {
                                if let Some(ref mut item) = self.editing_item {
                                    item.locked = !item.locked;
                                    actions.push(AppAction::WidgetUpdate(item.clone()));
                                    self.dirty = true;
                                }
                            }
                            GalHit::SwitchToGallery => {
                                self.editing_item = None;
                                self.focused_field = None;
                                self.dirty = true;
                            }
                            GalHit::DeleteCurrent => {
                                if let Some(item) = self.editing_item.take() {
                                    actions.push(AppAction::WidgetRemove(item.id));
                                    self.close();
                                }
                            }
                            GalHit::AddNow => {
                                let g = &GALLERY[self.selected];
                                actions.push(AppAction::WidgetAdd {
                                    kind: g.kind.into(),
                                    size: self.chosen_size.clone(),
                                    title: g.default_title.into(),
                                    subtitle: g.default_subtitle.into(),
                                    glass_style: self.chosen_glass.clone(),
                                    accent: self.chosen_accent.clone(),
                                });
                                self.close();
                            }
                        }
                    } else if y <= 46.0 {
                        self.focused_field = None;
                        self.dragging = true;
                        self.drag_offset = (x, y);
                    } else {
                        self.focused_field = None;
                        self.dirty = true;
                    }
                }
                _ => {}
            }
        }
    }

    pub fn render(
        &mut self,
        gpu: &GpuDevice,
        cfg: &MacDeskConfig,
        snap: &AppSnapshot,
        theme: &Theme,
    ) {
        if !self.open {
            self.win.hide_and_release();
            self.dirty = false;
            return;
        }
        if self
            .opened_at
            .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(120))
        {
            self.win.bring_to_front();
        } else {
            self.win.show();
        }

        let sel = self.selected;
        let chosen_size = self.chosen_size.clone();
        let chosen_glass = self.chosen_glass.clone();
        let chosen_accent = self.chosen_accent.clone();
        let editing_item = self.editing_item.clone();
        let focused_field = self.focused_field;
        let global_glass = cfg.widgets.glass_style.clone();
        let global_opacity = cfg.widgets.opacity;
        let hover_pos = self.hover_pos;
        let mut hits = Vec::new();

        let _ = self.win.render(gpu, |c: &mut GlassCanvas<'_>| {
            let root = RectF::new(8.0, 8.0, Self::W as f32 - 16.0, Self::H as f32 - 16.0);
            c.draw_liquid_glass_26(root, 24.0, theme, LiquidGlassStyle::Frosted, None, 1.04);

            // Sidebar (10 widget categories)
            let sb = RectF::new(root.x, root.y, 186.0, root.h);
            c.fill_rounded_rect(sb, 24.0, theme.surface_card);
            c.draw_line(
                sb.right(),
                root.y + 10.0,
                sb.right(),
                root.bottom() - 10.0,
                theme.glass_divider,
                0.8,
            );

            let close_r = RectF::new(sb.x + 14.0, sb.y + 14.0, 14.0, 14.0);
            c.fill_circle(close_r.cx(), close_r.cy(), 6.0, theme.danger);
            hits.push((close_r.inset(-4.0, -4.0), GalHit::Close));
            c.draw_text(
                "小组件库",
                RectF::new(sb.x + 38.0, sb.y + 10.0, 130.0, 22.0),
                14.0,
                TextWeight::Bold,
                theme.text,
                TextAlign::Left,
            );

            for (idx, g) in GALLERY.iter().enumerate() {
                let row = RectF::new(sb.x + 10.0, sb.y + 44.0 + idx as f32 * 44.0, sb.w - 20.0, 38.0);
                let active = editing_item.is_none() && idx == sel;
                let hov = hover_pos.is_some_and(|(x, y)| row.contains(x, y));
                if active {
                    c.fill_rounded_rect(row, 10.0, theme.accent);
                } else if hov {
                    c.fill_rounded_rect(row, 10.0, theme.glass_hover);
                }
                c.fill_circle(
                    row.x + 16.0,
                    row.cy(),
                    5.5,
                    if active {
                        Color::rgba(1.0, 1.0, 1.0, 0.94)
                    } else {
                        g.badge_color
                    },
                );
                c.draw_text(
                    g.name,
                    RectF::new(row.x + 29.0, row.y, 100.0, row.h),
                    12.2,
                    if active { TextWeight::SemiBold } else { TextWeight::Medium },
                    if active {
                        Color::rgba(1.0, 1.0, 1.0, 0.98)
                    } else {
                        theme.text
                    },
                    TextAlign::Left,
                );
                let tag = match g.default_size {
                    "wide" => "2×1",
                    "large" => "2×2",
                    _ => "1×1",
                };
                c.draw_text(
                    tag,
                    RectF::new(row.right() - 34.0, row.y, 26.0, row.h),
                    9.8,
                    TextWeight::SemiBold,
                    if active {
                        Color::rgba(1.0, 1.0, 1.0, 0.85)
                    } else {
                        theme.text_tertiary
                    },
                    TextAlign::Right,
                );
                hits.push((row, GalHit::Select(idx)));
            }

            // Right Stage & Controls
            let main = RectF::new(sb.right() + 20.0, root.y + 16.0, root.w - sb.w - 38.0, root.h - 32.0);
            let cls_btn = RectF::new(main.right() - 28.0, main.y, 28.0, 28.0);
            let hov_cls = hover_pos.is_some_and(|(x, y)| cls_btn.contains(x, y));
            c.fill_rounded_rect(cls_btn, 8.0, if hov_cls { theme.danger } else { theme.surface_card });
            c.draw_text(
                "×",
                cls_btn,
                16.0,
                TextWeight::SemiBold,
                if hov_cls {
                    Color::rgba(1.0, 1.0, 1.0, 0.98)
                } else {
                    theme.text
                },
                TextAlign::Center,
            );
            hits.push((cls_btn, GalHit::Close));

            let is_inspector = editing_item.is_some();
            let preview_item = editing_item.clone().unwrap_or_else(|| {
                let g = &GALLERY[sel];
                WidgetItemConfig {
                    id: "preview".into(),
                    kind: g.kind.into(),
                    size: chosen_size.clone(),
                    title: g.default_title.into(),
                    subtitle: g.default_subtitle.into(),
                    checked_mask: 1,
                    glass_style: chosen_glass.clone(),
                    accent: chosen_accent.clone(),
                    ..Default::default()
                }
            });

            let header_title = if is_inspector {
                format!("编辑组件 · {}", kind_label(&preview_item.kind))
            } else {
                GALLERY[sel].name.to_string()
            };
            let header_desc = if is_inspector {
                "点击文本框可直接改字，桌面卡片实时同步预览"
            } else {
                GALLERY[sel].desc
            };
            c.draw_text(
                &header_title,
                RectF::new(main.x, main.y, main.w - 40.0, 24.0),
                17.0,
                TextWeight::Bold,
                theme.text,
                TextAlign::Left,
            );
            c.draw_text(
                header_desc,
                RectF::new(main.x, main.y + 24.0, main.w, 18.0),
                11.5,
                TextWeight::Normal,
                theme.text_muted,
                TextAlign::Left,
            );

            // Live macOS 26 Wallpaper Showcase Stage
            let stage_h = if is_inspector { 156.0 } else { 208.0 };
            let stage = RectF::new(main.x, main.y + 48.0, main.w, stage_h);
            c.fill_gradient_rounded_rect(
                stage,
                18.0,
                Color::rgb_u8(18, 42, 98, 1.0),
                Color::rgb_u8(48, 118, 206, 1.0),
            );
            let (pw, ph) = match preview_item.size.as_str() {
                "wide" => (296.0_f32, 132.0_f32),
                "large" => (144.0_f32, 144.0_f32),
                _ => (138.0_f32, 138.0_f32),
            };
            let pv_scale_h = ph.min(stage.h - 20.0);
            let pv_scale_w = pw.min(stage.w - 30.0);
            let pv_rect = RectF::new(
                stage.cx() - pv_scale_w * 0.5,
                stage.cy() - pv_scale_h * 0.5,
                pv_scale_w,
                pv_scale_h,
            );
            let mut dummy_hits = Vec::new();
            render_widget_card(
                c,
                &preview_item,
                pv_rect,
                snap,
                theme,
                &global_glass,
                global_opacity,
                false,
                &mut dummy_hits,
            );

            let mut y = stage.bottom() + 14.0;

            // Optional inline Title & Subtitle editors in Inspector mode
            if let Some(ref item) = editing_item {
                let lbl_w = 52.0;
                let input_w = main.w - lbl_w - 6.0;

                c.draw_text("标题", RectF::new(main.x, y, lbl_w, 28.0), 12.0, TextWeight::SemiBold, theme.text, TextAlign::Left);
                let title_r = RectF::new(main.x + lbl_w + 6.0, y, input_w, 28.0);
                let t_focus = focused_field == Some(EditField::Title);
                c.fill_rounded_rect(title_r, 9.0, theme.input_bg);
                c.stroke_rounded_rect(
                    title_r,
                    9.0,
                    if t_focus { theme.accent } else { theme.glass_divider },
                    if t_focus { 1.3 } else { 0.8 },
                );
                let t_show = if t_focus { format!("{}|", item.title) } else { item.title.clone() };
                c.draw_text_ex(
                    if t_show.is_empty() { "点击输入标题…" } else { &t_show },
                    title_r.inset(10.0, 0.0),
                    12.0,
                    TextWeight::Normal,
                    if item.title.is_empty() && !t_focus { theme.text_tertiary } else { theme.text },
                    TextAlign::Left,
                    false,
                    true,
                );
                hits.push((title_r, GalHit::FocusField(EditField::Title)));
                y += 34.0;

                c.draw_text("内容", RectF::new(main.x, y, lbl_w, 28.0), 12.0, TextWeight::SemiBold, theme.text, TextAlign::Left);
                let sub_r = RectF::new(main.x + lbl_w + 6.0, y, input_w, 34.0);
                let s_focus = focused_field == Some(EditField::Subtitle);
                c.fill_rounded_rect(sub_r, 9.0, theme.input_bg);
                c.stroke_rounded_rect(
                    sub_r,
                    9.0,
                    if s_focus { theme.accent } else { theme.glass_divider },
                    if s_focus { 1.3 } else { 0.8 },
                );
                let s_flat = item.subtitle.replace('\n', " / ");
                let s_show = if s_focus { format!("{s_flat}|") } else { s_flat };
                c.draw_text_ex(
                    if s_show.is_empty() { "日期 YYYY-MM-DD / 备忘 / 待办(回车换行)" } else { &s_show },
                    sub_r.inset(10.0, 0.0),
                    11.5,
                    TextWeight::Normal,
                    if item.subtitle.is_empty() && !s_focus { theme.text_tertiary } else { theme.text },
                    TextAlign::Left,
                    false,
                    true,
                );
                hits.push((sub_r, GalHit::FocusField(EditField::Subtitle)));
                y += 42.0;
            }

            // Size Selector: 1×1 | 2×1 | 2×2
            c.draw_text("尺寸", RectF::new(main.x, y, 52.0, 26.0), 12.0, TextWeight::SemiBold, theme.text, TextAlign::Left);
            let mut sx = main.x + 58.0;
            for (sz, lbl) in [("small", "小号 1×1"), ("wide", "宽幅 2×1"), ("large", "大号 2×2")] {
                let r = RectF::new(sx, y, 92.0, 26.0);
                draw_pill_button(c, r, lbl, preview_item.size == sz, hover_pos.is_some_and(|(x, y)| r.contains(x, y)), theme);
                hits.push((r, GalHit::SetSize(sz)));
                sx += 98.0;
            }
            y += 34.0;

            // Glass Style Selector: 跟随 | 澄澈 | 柔色 | 磨砂
            c.draw_text("玻璃", RectF::new(main.x, y, 52.0, 26.0), 12.0, TextWeight::SemiBold, theme.text, TextAlign::Left);
            let mut gx = main.x + 58.0;
            for (val, lbl) in [
                (None, "跟随全局"),
                (Some("clear"), "澄澈 26"),
                (Some("tinted"), "柔色"),
                (Some("frosted"), "磨砂"),
            ] {
                let r = RectF::new(gx, y, 74.0, 26.0);
                let active = preview_item.glass_style.as_deref() == val;
                draw_pill_button(c, r, lbl, active, hover_pos.is_some_and(|(x, y)| r.contains(x, y)), theme);
                hits.push((r, GalHit::SetGlass(val)));
                gx += 80.0;
            }
            y += 34.0;

            // Accent Color Swatches (+ Opacity pills in Inspector mode)
            c.draw_text("色调", RectF::new(main.x, y, 52.0, 24.0), 12.0, TextWeight::SemiBold, theme.text, TextAlign::Left);
            let mut ax = main.x + 58.0;
            let def_r = RectF::new(ax, y, 42.0, 22.0);
            draw_pill_button(c, def_r, "默认", preview_item.accent.is_none(), hover_pos.is_some_and(|(x, y)| def_r.contains(x, y)), theme);
            hits.push((def_r, GalHit::SetAccent(None)));
            ax += 50.0;
            for (id, col) in ACCENTS {
                let sw = RectF::new(ax, y + 1.0, 20.0, 20.0);
                let active = preview_item.accent.as_deref() == Some(*id);
                c.fill_circle(sw.cx(), sw.cy(), 9.0, *col);
                if active {
                    c.stroke_circle(sw.cx(), sw.cy(), 11.2, theme.text, 1.4);
                }
                hits.push((sw.inset(-3.0, -3.0), GalHit::SetAccent(Some(id))));
                ax += 26.0;
            }
            if is_inspector {
                let mut ox = main.right() - 144.0;
                for (val, lbl) in [(Some(0.70_f32), "70%"), (None, "100%"), (Some(1.20), "120%")] {
                    let r = RectF::new(ox, y, 44.0, 22.0);
                    let active = match (preview_item.opacity, val) {
                        (None, None) => true,
                        (Some(a), Some(b)) => (a - b).abs() < 0.05,
                        _ => false,
                    };
                    draw_pill_button(c, r, lbl, active, hover_pos.is_some_and(|(x, y)| r.contains(x, y)), theme);
                    hits.push((r, GalHit::SetOpacity(val)));
                    ox += 48.0;
                }
            }

            // Bottom Action Bar
            let by = main.bottom() - 38.0;
            if let Some(ref item) = editing_item {
                let lock_btn = RectF::new(main.x, by, 96.0, 34.0);
                let add_more = RectF::new(lock_btn.right() + 8.0, by, 102.0, 34.0);
                let del_btn = RectF::new(add_more.right() + 8.0, by, 76.0, 34.0);
                let done_btn = RectF::new(main.right() - 96.0, by, 96.0, 34.0);
                draw_pill_button(
                    c,
                    lock_btn,
                    if item.locked { "已锁定位置" } else { "锁定位置" },
                    item.locked,
                    hover_pos.is_some_and(|(x, y)| lock_btn.contains(x, y)),
                    theme,
                );
                draw_pill_button(c, add_more, "+ 添新组件", false, hover_pos.is_some_and(|(x, y)| add_more.contains(x, y)), theme);
                c.fill_rounded_rect(del_btn, 10.0, theme.danger.with_alpha(0.22));
                c.draw_text("删除", del_btn, 12.5, TextWeight::SemiBold, theme.danger, TextAlign::Center);
                c.fill_rounded_rect(done_btn, 10.0, theme.accent);
                c.draw_text("完成", done_btn, 12.5, TextWeight::Bold, Color::rgba(1.0, 1.0, 1.0, 0.98), TextAlign::Center);
                hits.push((lock_btn, GalHit::ToggleLock));
                hits.push((add_more, GalHit::SwitchToGallery));
                hits.push((del_btn, GalHit::DeleteCurrent));
                hits.push((done_btn, GalHit::Close));
            } else {
                let add_btn = RectF::new(main.x, by, main.w, 36.0);
                c.fill_rounded_rect(add_btn, 12.0, theme.accent);
                c.draw_text(
                    &format!("+ 添加「{}」到桌面", GALLERY[sel].name),
                    add_btn,
                    13.5,
                    TextWeight::Bold,
                    Color::rgba(1.0, 1.0, 1.0, 0.98),
                    TextAlign::Center,
                );
                hits.push((add_btn, GalHit::AddNow));
            }
        });

        self.hits = hits;
        self.dirty = false;
    }
}

fn kind_label(kind: &str) -> &'static str {
    GALLERY
        .iter()
        .find(|g| g.kind == kind)
        .map(|g| g.name)
        .unwrap_or("小组件")
}
