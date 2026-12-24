//! Chat della sessione, uguale per chi controlla e per chi è controllato.

use super::i18n::t;
use super::theme::{self, muted};
use eframe::egui::{self, RichText};

/// Disegna i messaggi e la casella di testo. Ritorna il testo da inviare.
pub fn panel(ui: &mut egui::Ui, messages: &[(bool, String)], draft: &mut String) -> Option<String> {
    let mut send = None;
    // Casella in basso, messaggi sopra
    egui::TopBottomPanel::bottom(ui.id().with("scrivi")).show_separator_line(false).show_inside(ui, |ui| {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let width = ui.available_width() - 44.0;
            let field = theme::field(ui, draft, t("Scrivi un messaggio"), false, width);
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.button("↵").on_hover_text("Invia").clicked() || enter) && !draft.trim().is_empty() {
                send = Some(std::mem::take(draft).trim().to_string());
                field.request_focus();
            }
        });
    });
    egui::ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
        if messages.is_empty() {
            ui.label(muted(t("Nessun messaggio.")).small());
        }
        for (mine, text) in messages {
            let layout = if *mine {
                egui::Layout::right_to_left(egui::Align::TOP)
            } else {
                egui::Layout::left_to_right(egui::Align::TOP)
            };
            ui.with_layout(layout, |ui| {
                let fill = if *mine { theme::ACCENT.gamma_multiply(0.22) } else { theme::RAISED };
                egui::Frame::new()
                    .fill(fill)
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width() * 0.85);
                        ui.add(egui::Label::new(RichText::new(text)).wrap());
                    });
            });
        }
    });
    send
}
