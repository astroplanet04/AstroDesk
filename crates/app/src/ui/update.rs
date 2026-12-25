//! Banner "aggiornamento disponibile" in cima alla finestra.

use super::i18n::{fill, t};
use super::theme::{self, muted};
use super::App;
use crate::update::{self, Release};
use eframe::egui::{self, RichText};
use std::process::Command;
use std::sync::mpsc::{channel, Receiver};

pub(super) enum Updater {
    Checking(Receiver<Result<Release, String>>),
    /// release nuova e stato della casella "non mostrare più"
    Available(Release, bool),
    Installing(Release, Receiver<Result<Command, String>>),
    Failed(Release, String),
    Hidden,
}

impl Updater {
    /// Controlla in sottofondo, una volta per avvio.
    pub fn start(ctx: &egui::Context) -> Self {
        if std::env::var_os("ASTRODESK_NO_UPDATE").is_some() {
            return Self::Hidden;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(update::latest());
            ctx.request_repaint();
        });
        Self::Checking(rx)
    }
}

/// Cosa fare con la release trovata, data la versione per cui si è spuntato "non mostrare".
/// Ritorna (mostrare il banner, nuovo valore della preferenza).
pub fn decide(latest: &str, current: &str, hidden_for: &str) -> (bool, String) {
    if !update::newer(latest, current) {
        return (false, hidden_for.to_string());
    }
    if hidden_for == latest {
        return (false, hidden_for.to_string());
    }
    // Release successiva a quella nascosta: la spunta si azzera da sola
    (true, String::new())
}

impl App {
    pub(super) fn update_banner(&mut self, ctx: &egui::Context) {
        if let Updater::Checking(rx) = &self.update {
            let Ok(result) = rx.try_recv() else { return };
            self.update = match result {
                Ok(release) => {
                    let mut c = self.host.config.lock().unwrap();
                    let (show, hidden) = decide(&release.version, env!("CARGO_PKG_VERSION"), &c.hide_update);
                    if hidden != c.hide_update {
                        c.hide_update = hidden;
                        c.save();
                    }
                    if show {
                        Updater::Available(release, false)
                    } else {
                        Updater::Hidden
                    }
                }
                // Senza rete non si disturba nessuno
                Err(_) => Updater::Hidden,
            };
        }
        if let Updater::Installing(release, rx) = &self.update {
            if let Ok(result) = rx.try_recv() {
                match result.and_then(|mut cmd| cmd.spawn().map_err(|e| e.to_string())) {
                    // La nuova versione aspetta che questa chiuda
                    Ok(_) => std::process::exit(0),
                    Err(e) => self.update = Updater::Failed(release.clone(), e),
                }
            }
        }
        if matches!(self.update, Updater::Hidden | Updater::Checking(_)) {
            return;
        }

        let frame = egui::Frame::new()
            .fill(theme::RAISED)
            .stroke(egui::Stroke::new(1.0_f32, theme::LINE))
            .inner_margin(egui::Margin::symmetric(20, 6));
        let mut next = None;
        egui::TopBottomPanel::top("aggiornamento").frame(frame).show_separator_line(false).show(ctx, |ui| {
            ui.spacing_mut().interact_size.y = 24.0;
            ui.spacing_mut().button_padding = egui::vec2(10.0, 3.0);
            match &mut self.update {
                Updater::Available(release, dont_show) => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("●").color(theme::ACCENT).small());
                        ui.label(
                            RichText::new(fill(
                                "AstroDesk {} è disponibile (hai la {}). Vuoi aggiornare?",
                                &[&release.version, &env!("CARGO_PKG_VERSION")],
                            ))
                            .small(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(RichText::new(t("No")).small()).clicked() {
                                if *dont_show {
                                    let mut c = self.host.config.lock().unwrap();
                                    c.hide_update = release.version.clone();
                                    c.save();
                                }
                                next = Some(Updater::Hidden);
                            }
                            let yes = egui::Button::new(
                                RichText::new(t("Aggiorna")).small().color(theme::ON_ACCENT),
                            )
                            .fill(theme::ACCENT);
                            if !ui.add(yes).clicked() {
                                // niente da fare
                            } else if !update::can_self_update() {
                                // pacchetto di sistema o AppImage: si scarica dalla pagina
                                update::open_releases_page();
                                next = Some(Updater::Hidden);
                            } else {
                                let (tx, rx) = channel();
                                let (r, ctx) = (release.clone(), ui.ctx().clone());
                                std::thread::spawn(move || {
                                    let _ = tx.send(update::install(&r));
                                    ctx.request_repaint();
                                });
                                next = Some(Updater::Installing(release.clone(), rx));
                            }
                        });
                    });
                    ui.checkbox(dont_show, muted(t("Spunta se non vuoi vedere più questo banner")).small());
                }
                Updater::Installing(release, _) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            RichText::new(fill("Download di AstroDesk {} in corso…", &[&release.version]))
                                .small(),
                        );
                    });
                    ctx.request_repaint_after(std::time::Duration::from_millis(200));
                }
                Updater::Failed(release, error) => {
                    ui.horizontal(|ui| {
                        let text = super::i18n::dynamic(&format!("Aggiornamento non riuscito: {error}"));
                        ui.add(
                            egui::Label::new(
                                RichText::new(text).small().color(egui::Color32::from_rgb(255, 128, 122)),
                            )
                            .truncate(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(RichText::new(t("Chiudi")).small()).clicked() {
                                next = Some(Updater::Hidden);
                            }
                            if !release.page.is_empty() {
                                ui.hyperlink_to(RichText::new(t("Scarica dal sito")).small(), &release.page);
                            }
                        });
                    });
                }
                _ => {}
            }
        });
        if let Some(n) = next {
            self.update = n;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::decide;

    #[test]
    fn quando_mostrare_il_banner() {
        // versione nuova mai nascosta
        assert_eq!(decide("1.3.0", "1.2.0", ""), (true, String::new()));
        // nascosta con la spunta: niente banner, la preferenza resta
        assert_eq!(decide("1.3.0", "1.2.0", "1.3.0"), (false, "1.3.0".into()));
        // esce la 1.4.0: la spunta si azzera e il banner torna
        assert_eq!(decide("1.4.0", "1.2.0", "1.3.0"), (true, String::new()));
        // già aggiornato
        assert_eq!(decide("1.2.0", "1.2.0", ""), (false, String::new()));
    }
}
