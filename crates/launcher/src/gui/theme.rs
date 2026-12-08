//! OpenWSA 图形界面视觉主题、Windows 中文字体加载与常用卡片/徽章组件。

use std::path::Path;
use std::sync::Arc;

use eframe::egui::{
    self, Button, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Frame, IconData,
    Margin, RichText, Stroke, Theme, Ui, Vec2, Visuals,
};

/// 浅色 / 深色主题配色。
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub sidebar_bg: Color32,
    pub sidebar_hover: Color32,
    pub sidebar_active: Color32,
    pub header_bg: Color32,
    pub content_bg: Color32,
    pub card_bg: Color32,
    pub card_subtle_bg: Color32,
    pub status_bar_bg: Color32,
    pub border: Color32,
    pub accent: Color32,
    pub accent_text: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub success: Color32,
    pub success_bg: Color32,
    pub warning: Color32,
    pub warning_bg: Color32,
    pub danger: Color32,
    pub danger_bg: Color32,
    pub neutral: Color32,
    pub neutral_bg: Color32,
}

impl Palette {
    pub fn light() -> Self {
        Self {
            sidebar_bg: Color32::from_rgb(241, 245, 250),
            sidebar_hover: Color32::from_rgb(229, 237, 247),
            sidebar_active: Color32::from_rgb(217, 232, 249),
            header_bg: Color32::from_rgb(255, 255, 255),
            content_bg: Color32::from_rgb(246, 248, 251),
            card_bg: Color32::from_rgb(255, 255, 255),
            card_subtle_bg: Color32::from_rgb(248, 250, 252),
            status_bar_bg: Color32::from_rgb(236, 241, 248),
            border: Color32::from_rgb(218, 226, 236),
            accent: Color32::from_rgb(0, 103, 192),
            accent_text: Color32::from_rgb(0, 78, 146),
            text_primary: Color32::from_rgb(23, 33, 47),
            text_secondary: Color32::from_rgb(86, 101, 122),
            success: Color32::from_rgb(16, 124, 16),
            success_bg: Color32::from_rgb(230, 244, 234),
            warning: Color32::from_rgb(180, 83, 9),
            warning_bg: Color32::from_rgb(254, 243, 199),
            danger: Color32::from_rgb(196, 43, 28),
            danger_bg: Color32::from_rgb(253, 232, 232),
            neutral: Color32::from_rgb(100, 116, 139),
            neutral_bg: Color32::from_rgb(234, 239, 245),
        }
    }

    pub fn dark() -> Self {
        Self {
            sidebar_bg: Color32::from_rgb(24, 28, 36),
            sidebar_hover: Color32::from_rgb(35, 42, 54),
            sidebar_active: Color32::from_rgb(30, 58, 92),
            header_bg: Color32::from_rgb(30, 35, 45),
            content_bg: Color32::from_rgb(20, 24, 31),
            card_bg: Color32::from_rgb(30, 35, 45),
            card_subtle_bg: Color32::from_rgb(25, 30, 39),
            status_bar_bg: Color32::from_rgb(24, 28, 36),
            border: Color32::from_rgb(52, 61, 76),
            accent: Color32::from_rgb(76, 166, 245),
            accent_text: Color32::from_rgb(147, 206, 255),
            text_primary: Color32::from_rgb(236, 241, 248),
            text_secondary: Color32::from_rgb(154, 168, 188),
            success: Color32::from_rgb(74, 222, 128),
            success_bg: Color32::from_rgb(22, 54, 37),
            warning: Color32::from_rgb(251, 191, 36),
            warning_bg: Color32::from_rgb(66, 48, 18),
            danger: Color32::from_rgb(248, 113, 113),
            danger_bg: Color32::from_rgb(69, 26, 26),
            neutral: Color32::from_rgb(148, 163, 184),
            neutral_bg: Color32::from_rgb(42, 49, 62),
        }
    }

    pub fn for_mode(dark: bool) -> Self {
        if dark { Self::dark() } else { Self::light() }
    }
}

/// 将 Windows 原生 Microsoft YaHei UI 与 Consolas 安装为首选字体，确保中文与等宽日志清晰显示。
/// 若系统字体文件不存在，仍会由 `eframe` 内置的 `SystemFontProvider` 自动回退。
pub fn install_windows_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let fonts_dir = std::env::var_os("WINDIR")
        .map(|w| Path::new(&w).join("Fonts"))
        .unwrap_or_else(|| Path::new(r"C:\Windows\Fonts").to_path_buf());

    // 1. 首选 UI 字体：Microsoft YaHei UI（msyh.ttc 索引 1 为 UI 变体，索引 0 为标准雅黑）
    let cjk_candidates: &[(&str, u32)] = &[
        ("msyh.ttc", 1),
        ("msyh.ttf", 0),
        ("simhei.ttf", 0),
        ("simsun.ttc", 0),
    ];
    for (file, index) in cjk_candidates {
        let path = fonts_dir.join(file);
        if let Ok(bytes) = std::fs::read(&path) {
            let mut data = FontData::from_owned(bytes);
            data.index = *index;
            fonts.font_data.insert("msyh_ui".to_owned(), Arc::new(data));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "msyh_ui".to_owned());
            // 等宽字体也把微软雅黑作为中文字符回退，避免日志/诊断里的中文出现方块。
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .push("msyh_ui".to_owned());
            break;
        }
    }

    // 2. 等宽字体：Consolas（放在 Monospace 首位，中文自动回退到上方的 msyh_ui）
    let mono_path = fonts_dir.join("consola.ttf");
    if let Ok(bytes) = std::fs::read(&mono_path) {
        fonts
            .font_data
            .insert("consolas".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "consolas".to_owned());
    }

    ctx.set_fonts(fonts);
}

/// 构造指定深浅模式的 Windows 11 风格 `Visuals`。
fn build_visuals(dark: bool) -> Visuals {
    let p = Palette::for_mode(dark);
    let mut visuals = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };

    visuals.panel_fill = p.content_bg;
    visuals.window_fill = p.card_bg;
    visuals.extreme_bg_color = p.card_subtle_bg;
    visuals.text_edit_bg_color = Some(p.card_subtle_bg);
    visuals.faint_bg_color = p.sidebar_bg;
    visuals.selection.bg_fill = p.accent;
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.hyperlink_color = p.accent;

    visuals.widgets.noninteractive.bg_fill = p.card_bg;
    visuals.widgets.noninteractive.weak_bg_fill = p.card_subtle_bg;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = p.card_subtle_bg;
    visuals.widgets.inactive.weak_bg_fill = p.card_subtle_bg;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = p.sidebar_hover;
    visuals.widgets.hovered.weak_bg_fill = p.sidebar_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    visuals.widgets.active.bg_fill = p.sidebar_active;
    visuals.widgets.active.weak_bg_fill = p.sidebar_active;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.window_stroke = Stroke::new(1.0, p.border);
    visuals
}

/// 注册浅色/深色两套 Windows 11 主题并激活指定模式（使用 `set_visuals_of` 防止首帧被系统主题覆盖）。
pub fn apply_style(ctx: &egui::Context, dark: bool) {
    ctx.set_visuals_of(Theme::Light, build_visuals(false));
    ctx.set_visuals_of(Theme::Dark, build_visuals(true));
    ctx.set_theme(if dark { Theme::Dark } else { Theme::Light });

    ctx.global_style_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(12.0, 6.0);
        style.spacing.interact_size.y = 28.0;
        style.spacing.scroll = egui::style::ScrollStyle::thin();
    });
}

/// 标准内容卡片外框。
pub fn card_frame(p: &Palette) -> Frame {
    Frame::new()
        .fill(p.card_bg)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(14))
}

/// 内嵌只读终端 / 输出框样式。
pub fn output_frame(p: &Palette) -> Frame {
    Frame::new()
        .fill(p.card_subtle_bg)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(10))
}

/// 卡片小标题。
pub fn section_title(ui: &mut Ui, p: &Palette, title: &str) {
    ui.label(
        RichText::new(title)
            .size(14.5)
            .strong()
            .color(p.text_primary),
    );
    ui.add_space(4.0);
}

/// 带圆点与底色的紧凑状态徽章（固定左圆点 + 右文字，不受外层右对齐布局反转或拉伸）。
pub fn status_pill(ui: &mut Ui, fg: Color32, bg: Color32, text: &str) {
    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.label(
                RichText::new(format!("● {text}"))
                    .size(12.5)
                    .strong()
                    .color(fg),
            );
        });
}

/// 紧凑配置标签（Chip）。
pub fn info_chip(ui: &mut Ui, p: &Palette, text: &str) {
    Frame::new()
        .fill(p.neutral_bg)
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(12.0).color(p.text_secondary));
        });
}

/// 强调主操作按钮（Windows 11 Accent Blue）。
pub fn primary_button(ui: &mut Ui, p: &Palette, text: &str, enabled: bool) -> egui::Response {
    let fill = if enabled { p.accent } else { p.neutral_bg };
    let fg = if enabled {
        Color32::WHITE
    } else {
        p.text_secondary
    };
    ui.add_enabled(
        enabled,
        Button::new(RichText::new(text).strong().color(fg))
            .fill(fill)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(6)),
    )
}

/// 危险操作按钮（例如强制结束、强制停止）。
pub fn danger_button(ui: &mut Ui, p: &Palette, text: &str, enabled: bool) -> egui::Response {
    let fill = if enabled { p.danger_bg } else { p.neutral_bg };
    let fg = if enabled { p.danger } else { p.text_secondary };
    let stroke = if enabled {
        Stroke::new(1.0, p.danger)
    } else {
        Stroke::new(1.0, p.border)
    };
    ui.add_enabled(
        enabled,
        Button::new(RichText::new(text).color(fg))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(6)),
    )
}

/// 程序化生成 32×32 RGBA 窗口图标（深蓝圆角方块 + 白色四格窗标），避免显示默认占位图标。
pub fn make_app_icon() -> IconData {
    const SIZE: usize = 32;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let idx = (y * SIZE + x) * 4;
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            // 圆角矩形距离场
            let r = 6.5f32;
            let cx = fx.clamp(r, SIZE as f32 - r);
            let cy = fy.clamp(r, SIZE as f32 - r);
            let dist = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            if dist > r {
                continue;
            }
            // 轻微纵向蓝青渐变
            let t = y as f32 / (SIZE as f32 - 1.0);
            let mut cr = (0.0 + 14.0 * t) as u8;
            let mut cg = (120.0 - 24.0 * t) as u8;
            let mut cb = (212.0 - 20.0 * t) as u8;

            // 中央四格窗口图形（象征 Windows + Android 应用窗口）
            let in_left = (8..=14).contains(&x);
            let in_right = (17..=23).contains(&x);
            let in_top = (8..=14).contains(&y);
            let in_bottom = (17..=23).contains(&y);
            if (in_left || in_right) && (in_top || in_bottom) {
                if in_right && in_bottom {
                    // 右下格用安卓亮绿点缀
                    cr = 109;
                    cg = 229;
                    cb = 148;
                } else {
                    cr = 248;
                    cg = 251;
                    cb = 255;
                }
            }

            rgba[idx] = cr;
            rgba[idx + 1] = cg;
            rgba[idx + 2] = cb;
            rgba[idx + 3] = 255;
        }
    }
    IconData {
        rgba,
        width: SIZE as u32,
        height: SIZE as u32,
    }
}
