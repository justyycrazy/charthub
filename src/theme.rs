//! 视觉主题：配色、字体（内置 Noto Sans CJK SC）与 egui 样式。

use std::collections::BTreeMap;

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontId, Margin, TextStyle, Vec2};

use self::palette as pal;

/// 调色板（深色、清冷、简洁、紧凑的专业行情工具风格）。
pub mod palette {
    use egui::Color32;

    /// 主背景 #0c1218。
    pub const BG: Color32 = Color32::from_rgb(0x0c, 0x12, 0x18);
    /// 面板背景 #111b23。
    pub const PANEL: Color32 = Color32::from_rgb(0x11, 0x1b, 0x23);
    /// 次级面板 #0e151c。
    pub const PANEL2: Color32 = Color32::from_rgb(0x0e, 0x15, 0x1c);
    /// 边框 #202b35。
    pub const BORDER: Color32 = Color32::from_rgb(0x20, 0x2b, 0x35);
    /// 强边框 #2b3945。
    pub const BORDER2: Color32 = Color32::from_rgb(0x2b, 0x39, 0x45);
    /// 主文字 #dce5ec。
    pub const TEXT: Color32 = Color32::from_rgb(0xdc, 0xe5, 0xec);
    /// 次文字 #778795。
    pub const SUB: Color32 = Color32::from_rgb(0x77, 0x87, 0x95);
    /// 弱文字 #6f8797。
    pub const FAINT: Color32 = Color32::from_rgb(0x6f, 0x87, 0x97);
    /// 选中态：低饱和冷蓝。
    pub const ACCENT: Color32 = Color32::from_rgb(0x5e, 0x8f, 0xc7);
    pub const ACCENT_DIM: Color32 = Color32::from_rgb(0x2e, 0x4d, 0x6e);
    pub const ACCENT_BG: Color32 = Color32::from_rgb(0x16, 0x22, 0x2c);
    pub const HOVER_BG: Color32 = Color32::from_rgb(0x1a, 0x28, 0x33);
    pub const ACTIVE_BG: Color32 = Color32::from_rgb(0x22, 0x30, 0x3c);
    /// 上涨（红）#f45b69。
    pub const UP: Color32 = Color32::from_rgb(0xf4, 0x5b, 0x69);
    /// 下跌（绿）#18b886。
    pub const DOWN: Color32 = Color32::from_rgb(0x18, 0xb8, 0x86);
    pub const WARN: Color32 = Color32::from_rgb(0xd9, 0xa1, 0x3c);
    /// 收藏星标（金黄色实心）。
    pub const GOLD: Color32 = Color32::from_rgb(0xe0, 0xb2, 0x5a);
    /// 图表网格线。
    pub const GRID: Color32 = Color32::from_rgb(0x18, 0x23, 0x2d);
}

/// 构造线宽 / 颜色描边（显式 `f32` 参数，避免字面量类型回退告警）。
pub fn stroke(width: f32, color: Color32) -> egui::Stroke {
    egui::Stroke::new(width, color)
}

/// 内置中文字体：Noto Sans SC（简体中文 SubsetOTF，约 8.3MB，SIL OFL 1.1，
/// 见 assets/fonts/LICENSE-NotoSansCJK.txt）。
/// 相比完整 CJK 版本（16.4MB）节省约一半体积；覆盖范围由 tests/ui_font_coverage.rs 保证。
pub const NOTO_SC: &[u8] = include_bytes!("../assets/fonts/NotoSansSC-Regular.otf");

const NOTO_SC_KEY: &str = "noto_sc";

/// 安装字体：Latin 使用 egui 内置字体，中文回退到内置的 Noto Sans CJK SC。
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        NOTO_SC_KEY.to_owned(),
        std::sync::Arc::new(FontData::from_static(NOTO_SC)),
    );
    // 界面主字体：中文优先（拉丁字符也由 Noto 覆盖）。
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, NOTO_SC_KEY.to_owned());
    // 等宽族：拉丁/数字用内置 Hack，中文回退 Noto。
    fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default()
        .push(NOTO_SC_KEY.to_owned());
    ctx.set_fonts(fonts);
}

/// 每帧应用样式（幂等）。
/// egui 0.37 引入明暗双主题：固定使用深色主题，并把两个主题的样式都覆盖为我们的深色配置。
pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.visuals = build_visuals();
        style.spacing = build_spacing();
        style.text_styles = build_text_styles();
        // 界面全部为自绘控件，无过渡动画需求：内置动画瞬时完成。
        style.animation_time = 0.0;
    });
}

fn build_visuals() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    v.override_text_color = Some(pal::TEXT);
    v.panel_fill = pal::PANEL;
    v.window_fill = pal::PANEL;
    v.extreme_bg_color = pal::BG;
    v.faint_bg_color = pal::PANEL2;
    v.code_bg_color = pal::PANEL2;
    v.window_stroke = stroke(1.0, pal::BORDER2);
    v.window_corner_radius = CornerRadius::same(6);
    v.menu_corner_radius = CornerRadius::same(4);
    v.hyperlink_color = pal::ACCENT;
    v.selection.bg_fill = pal::ACCENT_DIM;
    v.selection.stroke = stroke(1.0, pal::ACCENT);

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = pal::PANEL;
    w.noninteractive.weak_bg_fill = pal::PANEL;
    w.noninteractive.bg_stroke = stroke(1.0, pal::BORDER);
    w.noninteractive.fg_stroke = stroke(1.0, pal::SUB);

    w.inactive.bg_fill = pal::ACCENT_BG;
    w.inactive.weak_bg_fill = pal::ACCENT_BG;
    w.inactive.bg_stroke = stroke(1.0, pal::BORDER);
    w.inactive.fg_stroke = stroke(1.0, pal::TEXT);

    w.hovered.bg_fill = pal::HOVER_BG;
    w.hovered.weak_bg_fill = pal::HOVER_BG;
    w.hovered.bg_stroke = stroke(1.0, pal::BORDER2);
    w.hovered.fg_stroke = stroke(1.0, pal::TEXT);

    w.active.bg_fill = pal::ACTIVE_BG;
    w.active.weak_bg_fill = pal::ACTIVE_BG;
    w.active.bg_stroke = stroke(1.0, pal::ACCENT);
    w.active.fg_stroke = stroke(1.0, pal::TEXT);

    v
}

fn build_spacing() -> egui::Spacing {
    egui::Spacing {
        item_spacing: Vec2::new(6.0, 4.0),
        button_padding: Vec2::new(6.0, 3.0),
        interact_size: Vec2::new(40.0, 22.0),
        indent: 14.0,
        icon_width: 18.0,
        icon_width_inner: 12.0,
        icon_spacing: 4.0,
        menu_margin: Margin::same(6),
        window_margin: Margin::same(12),
        scroll: egui::style::ScrollStyle {
            bar_width: 8.0,
            floating: false,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn build_text_styles() -> BTreeMap<TextStyle, FontId> {
    let mut styles = BTreeMap::new();
    styles.insert(TextStyle::Heading, FontId::proportional(14.0));
    styles.insert(TextStyle::Body, FontId::proportional(12.5));
    styles.insert(TextStyle::Button, FontId::proportional(12.0));
    styles.insert(TextStyle::Small, FontId::proportional(10.5));
    styles.insert(TextStyle::Monospace, FontId::monospace(12.0));
    styles
}
