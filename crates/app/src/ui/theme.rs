//! Colori, caratteri e componenti comuni.

use eframe::egui::{self, Color32, FontFamily, FontId, RichText, Stroke};
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(12, 14, 15);
pub const SURFACE: Color32 = Color32::from_rgb(20, 23, 24);
pub const RAISED: Color32 = Color32::from_rgb(31, 35, 37);
pub const LINE: Color32 = Color32::from_rgb(44, 49, 52);
pub const TEXT: Color32 = Color32::from_rgb(236, 239, 238);
pub const MUTED: Color32 = Color32::from_rgb(150, 159, 157);
pub const ACCENT: Color32 = Color32::from_rgb(255, 178, 36);
pub const ON_ACCENT: Color32 = Color32::from_rgb(26, 18, 4);
pub const OK: Color32 = Color32::from_rgb(76, 195, 138);
pub const DANGER: Color32 = Color32::from_rgb(178, 42, 48);

/// Simboli: Segoe Fluent Icons su Windows, il carattere di icone incluso in egui altrove.
pub mod icon {
    #[cfg(windows)]
    pub const SETTINGS: &str = "\u{E713}";
    #[cfg(not(windows))]
    pub const SETTINGS: &str = "⚙";
    #[cfg(windows)]
    pub const COPY: &str = "\u{E8C8}";
    #[cfg(not(windows))]
    pub const COPY: &str = "🗐";
    #[cfg(windows)]
    pub const REFRESH: &str = "\u{E72C}";
    #[cfg(not(windows))]
    pub const REFRESH: &str = "🔄";
    #[cfg(windows)]
    pub const BACK: &str = "\u{E72B}";
    #[cfg(not(windows))]
    pub const BACK: &str = "⬅";
    #[cfg(windows)]
    pub const CLOSE: &str = "\u{E711}";
    #[cfg(not(windows))]
    pub const CLOSE: &str = "🗙";
    #[cfg(windows)]
    pub const FULL: &str = "\u{E740}";
    #[cfg(not(windows))]
    pub const FULL: &str = "⛶";
    #[cfg(windows)]
    pub const WINDOW: &str = "\u{E73F}";
    #[cfg(not(windows))]
    pub const WINDOW: &str = "🗗";
    #[cfg(windows)]
    pub const DELETE: &str = "\u{E74D}";
    #[cfg(not(windows))]
    pub const DELETE: &str = "🗑";
    #[cfg(windows)]
    pub const EDIT: &str = "\u{E70F}";
    #[cfg(not(windows))]
    pub const EDIT: &str = "✏";
    #[cfg(windows)]
    pub const FOLDER: &str = "\u{E8B7}";
    #[cfg(not(windows))]
    pub const FOLDER: &str = "📁";
    #[cfg(windows)]
    pub const FILE: &str = "\u{E7C3}";
    #[cfg(not(windows))]
    pub const FILE: &str = "📄";
    #[cfg(windows)]
    pub const DOWNLOAD: &str = "\u{E896}";
    #[cfg(not(windows))]
    pub const DOWNLOAD: &str = "⬇";
    #[cfg(windows)]
    pub const UP: &str = "\u{E74A}";
    #[cfg(not(windows))]
    pub const UP: &str = "⬆";
    #[cfg(windows)]
    pub const DONE: &str = "\u{E8FB}";
    #[cfg(not(windows))]
    pub const DONE: &str = "✔";
    #[cfg(windows)]
    pub const MONITOR: &str = "\u{E7F4}";
    #[cfg(not(windows))]
    pub const MONITOR: &str = "🖥";
    #[cfg(windows)]
    pub const SEND: &str = "\u{E724}";
    #[cfg(not(windows))]
    pub const SEND: &str = "➡";
    #[cfg(windows)]
    pub const SEARCH: &str = "\u{E721}";
    #[cfg(not(windows))]
    pub const SEARCH: &str = "🔍";
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn icons(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

pub fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text).color(MUTED)
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    let mono = fonts.families[&FontFamily::Monospace].clone();
    // Caratteri del sistema, se ci sono; altrimenti restano quelli inclusi in egui
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:/Windows".into());
    let win = |f: &str| format!("{windir}/Fonts/{f}");
    let sets = [
        (
            FontFamily::Proportional,
            vec![
                win("segoeui.ttf"),
                "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf".into(),
                "/usr/share/fonts/noto/NotoSans-Regular.ttf".into(),
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf".into(),
            ],
            &fallback,
        ),
        (
            FontFamily::Name("semibold".into()),
            vec![
                win("seguisb.ttf"),
                win("segoeuib.ttf"),
                "/usr/share/fonts/truetype/noto/NotoSans-SemiBold.ttf".into(),
                "/usr/share/fonts/noto/NotoSans-SemiBold.ttf".into(),
                "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf".into(),
            ],
            &fallback,
        ),
        (FontFamily::Name("icons".into()), vec![win("SegoeIcons.ttf"), win("segmdl2.ttf")], &fallback),
        (FontFamily::Monospace, vec![win("consola.ttf")], &mono),
    ];
    for (family, files, rest) in sets {
        // Se il carattere manca restano quelli inclusi in egui
        let mut names = rest.clone();
        if let Some((name, data)) = files
            .iter()
            .filter(|f| cfg!(windows) || !f.contains(&windir))
            .find_map(|f| std::fs::read(f).ok().map(|d| (f.clone(), d)))
        {
            fonts.font_data.insert(name.clone(), Arc::new(egui::FontData::from_owned(data)));
            names.insert(0, name);
        }
        fonts.families.insert(family, names);
    }
    ctx.set_fonts(fonts);

    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = RAISED;
    v.window_stroke = Stroke::new(1.0_f32, LINE);
    v.extreme_bg_color = BG;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = ACCENT.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, LINE);
    v.widgets.noninteractive.corner_radius = 6.into();
    let states = [
        (&mut v.widgets.inactive, RAISED, LINE),
        (&mut v.widgets.hovered, Color32::from_rgb(42, 47, 50), Color32::from_rgb(78, 86, 90)),
        (&mut v.widgets.active, Color32::from_rgb(52, 58, 61), ACCENT),
        (&mut v.widgets.open, Color32::from_rgb(42, 47, 50), LINE),
    ];
    for (w, fill, line) in states {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::new(1.0_f32, line);
        w.fg_stroke = Stroke::new(1.5_f32, TEXT);
        w.corner_radius = 6.into();
        w.expansion = 0.0;
    }
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.button_padding = egui::vec2(12.0, 7.0);
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.interact_size.y = 32.0;
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(14.5));
        s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(14.5));
        s.text_styles.insert(egui::TextStyle::Small, FontId::proportional(12.5));
        s.interaction.selectable_labels = false;
    });
}

pub fn primary(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    let (fill, color) = if enabled { (ACCENT, ON_ACCENT) } else { (RAISED, MUTED) };
    let label = RichText::new(text).font(semibold(15.0)).color(color);
    let button = egui::Button::new(label).fill(fill).stroke(Stroke::NONE).min_size([120.0, 38.0].into());
    let cursor = if enabled { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Default };
    ui.add(button.sense(if enabled { egui::Sense::click() } else { egui::Sense::hover() }))
        .on_hover_cursor(cursor)
}

/// Icona e testo nello stesso pulsante.
pub fn labeled_button(ui: &mut egui::Ui, icon: &str, text: &str) -> egui::Response {
    let mut job = egui::text::LayoutJob::default();
    let format = |font_id| egui::TextFormat {
        font_id,
        color: TEXT,
        valign: egui::Align::Center,
        ..Default::default()
    };
    job.append(icon, 0.0, format(icons(14.0)));
    job.append(text, 10.0, format(FontId::proportional(14.5)));
    ui.button(job)
}

/// Pulsante con la sola icona; il significato compare al passaggio del mouse.
pub fn icon_button(ui: &mut egui::Ui, icon: &str, hint: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(icon).font(icons(14.0)))
            .frame(true)
            .min_size([32.0, 32.0].into())
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE),
    )
    .on_hover_text(hint)
}

pub fn field(ui: &mut egui::Ui, value: &mut String, hint: &str, secret: bool, width: f32) -> egui::Response {
    ui.add(
        egui::TextEdit::singleline(value)
            .password(secret)
            .hint_text(muted(hint))
            .margin(egui::vec2(12.0, 9.0))
            .desired_width(width),
    )
}

/// Riga con titolo, spiegazione e interruttore a destra. True se è cambiato.
pub fn switch(ui: &mut egui::Ui, on: &mut bool, title: &str, note: &str) -> bool {
    let width = ui.available_width();
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(width, 50.0), egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(response.id, *on);
    let p = ui.painter();
    p.text(
        rect.left_top() + egui::vec2(0.0, 5.0),
        egui::Align2::LEFT_TOP,
        title,
        FontId::proportional(15.0),
        TEXT,
    );
    p.text(
        rect.left_top() + egui::vec2(0.0, 27.0),
        egui::Align2::LEFT_TOP,
        note,
        FontId::proportional(12.5),
        MUTED,
    );
    let track = egui::Rect::from_center_size(
        egui::pos2(rect.right() - 22.0, rect.center().y),
        egui::vec2(40.0, 22.0),
    );
    let off = if response.hovered() { LINE } else { RAISED };
    p.rect(track, 11.0, off.lerp_to_gamma(ACCENT, t), Stroke::new(1.0_f32, LINE), egui::StrokeKind::Inside);
    let x = egui::lerp(track.left() + 11.0..=track.right() - 11.0, t);
    p.circle_filled(egui::pos2(x, track.center().y), 7.0, MUTED.lerp_to_gamma(ON_ACCENT, t));
    response.on_hover_cursor(egui::CursorIcon::PointingHand).changed()
}

/// Pallino colorato più testo di stato.
pub fn status(ui: &mut egui::Ui, ok: bool, text: &str) {
    ui.spacing_mut().interact_size.y = 20.0;
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 18.0), egui::Sense::hover());
        ui.painter().circle_filled(rect.center(), 3.5, if ok { OK } else { MUTED });
        ui.add(egui::Label::new(muted(super::i18n::dynamic(text)).size(12.5)).wrap());
    });
}

/// "3:07" oppure "1:02:09"
pub fn duration(d: std::time::Duration) -> String {
    let s = d.as_secs();
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

pub fn size(bytes: u64) -> String {
    let mut n = bytes as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if n < 1024.0 {
            return if unit == "B" { format!("{bytes} B") } else { format!("{n:.1} {unit}") };
        }
        n /= 1024.0;
    }
    format!("{n:.1} TB")
}

pub fn ago(seconds: u64) -> String {
    match seconds {
        0..=59 => super::i18n::t("adesso").into(),
        60..=3599 => super::i18n::fill("{} min fa", &[&(seconds / 60)]),
        3600..=86399 => super::i18n::fill("{} h fa", &[&(seconds / 3600)]),
        86400..=172799 => super::i18n::t("ieri").into(),
        _ => super::i18n::fill("{} giorni fa", &[&(seconds / 86400)]),
    }
}
