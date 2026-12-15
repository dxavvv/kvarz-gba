//! Wygląd interfejsu: ciemny motyw z turkusowym akcentem.

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle};

pub const ACCENT: Color32 = Color32::from_rgb(0x3F, 0xD0, 0xC9);
pub const ACCENT_DIM: Color32 = Color32::from_rgb(0x1F, 0x6E, 0x6A);
pub const VIOLET: Color32 = Color32::from_rgb(0x9A, 0x7B, 0xFF);
pub const BG: Color32 = Color32::from_rgb(0x0E, 0x10, 0x16);
pub const PANEL: Color32 = Color32::from_rgb(0x15, 0x18, 0x20);
pub const CARD: Color32 = Color32::from_rgb(0x1C, 0x20, 0x2A);
pub const CARD_HOVER: Color32 = Color32::from_rgb(0x26, 0x2B, 0x38);
pub const TEXT: Color32 = Color32::from_rgb(0xE6, 0xE9, 0xF0);
pub const MUTED: Color32 = Color32::from_rgb(0x8A, 0x92, 0xA6);
pub const WARN: Color32 = Color32::from_rgb(0xFF, 0xB4, 0x54);
pub const ERROR: Color32 = Color32::from_rgb(0xFF, 0x6B, 0x7A);
/// Kolor nagrywania i mikrofonu.
pub const REC: Color32 = Color32::from_rgb(0xFF, 0x4D, 0x5E);
/// Cienka linia podziału i obramowania (jedna wartość w całym programie).
pub const LINE: Color32 = Color32::from_rgb(0x2A, 0x30, 0x40);
/// Podniesiona powierzchnia (przyciski, kafelki w stanie spoczynku).
pub const RAISED: Color32 = Color32::from_rgb(0x22, 0x27, 0x33);

/// Promienie zaokrągleń – trzy stopnie, żeby wszystko wyglądało jak z jednej rodziny.
pub const R_SM: f32 = 6.0;
pub const R_MD: f32 = 10.0;
pub const R_LG: f32 = 14.0;

/// Podzbiór Noto Sans SC (SIL OFL 1.1) – tylko znaki użyte w tłumaczeniach, ok. 100 KB.
/// Generowany skryptem `tools/subset_font.py`; licencja w `assets/OFL.txt`.
const CJK_FONT: &[u8] = include_bytes!("../assets/NotoSansSC-subset.otf");

/// Dokłada chińskie znaki do domyślnych czcionek egui (jako ostatnia czcionka zapasowa).
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "noto-sans-sc".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(CJK_FONT)),
    );
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push("noto-sans-sc".to_owned());
    }
    ctx.set_fonts(fonts);
}

pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);
    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = Color32::from_rgb(0x18, 0x1B, 0x24);
    v.extreme_bg_color = BG;
    v.faint_bg_color = Color32::from_rgb(0x1A, 0x1E, 0x28);
    v.window_stroke = Stroke::new(1.0, LINE);
    v.window_corner_radius = CornerRadius::same(R_LG as u8);
    v.menu_corner_radius = CornerRadius::same(R_MD as u8);
    v.window_shadow = egui::epaint::Shadow {
        offset: [0, 8],
        blur: 28,
        spread: 0,
        color: Color32::from_black_alpha(110),
    };
    v.popup_shadow = egui::epaint::Shadow {
        offset: [0, 6],
        blur: 20,
        spread: 0,
        color: Color32::from_black_alpha(100),
    };
    v.override_text_color = Some(TEXT);
    v.hyperlink_color = ACCENT;
    v.selection.bg_fill = ACCENT_DIM;
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    let radius = CornerRadius::same(R_MD as u8);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = radius;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x3A, 0x41, 0x55));
    v.widgets.inactive.bg_fill = LINE;
    v.widgets.inactive.weak_bg_fill = RAISED;
    v.widgets.hovered.bg_fill = CARD_HOVER;
    v.widgets.hovered.weak_bg_fill = CARD_HOVER;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT_DIM);
    v.widgets.active.bg_fill = ACCENT_DIM;
    v.widgets.active.weak_bg_fill = ACCENT_DIM;
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    ctx.set_visuals(v);

    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(14.0, 7.0);
        s.spacing.window_margin = egui::Margin::same(14);
        s.spacing.interact_size.y = 28.0;
        s.spacing.menu_margin = egui::Margin::same(8);
        s.text_styles.insert(
            TextStyle::Heading,
            FontId::new(17.0, FontFamily::Proportional),
        );
        s.text_styles
            .insert(TextStyle::Body, FontId::new(14.5, FontFamily::Proportional));
        s.text_styles.insert(
            TextStyle::Button,
            FontId::new(14.5, FontFamily::Proportional),
        );
        s.text_styles.insert(
            TextStyle::Small,
            FontId::new(12.0, FontFamily::Proportional),
        );
        s.text_styles.insert(
            TextStyle::Monospace,
            FontId::new(13.5, FontFamily::Monospace),
        );
    });
}
