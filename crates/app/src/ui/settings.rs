//! Pagina delle impostazioni. Gli interruttori si applicano subito.

use super::theme::{self, icon, muted};
use super::{App, Page};
use crate::system;
use eframe::egui::{self, RichText};

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(20.0);
    ui.label(RichText::new(title).font(theme::semibold(17.0)));
    ui.add_space(2.0);
}

impl App {
    pub(super) fn settings(&mut self, ctx: &egui::Context) {
        let frame = egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin {
            left: 40,
            right: 40,
            top: 24,
            bottom: 16,
        });
        // Colonna centrata nelle finestre larghe
        let mut frame = frame;
        let side = ((ctx.screen_rect().width() - 640.0) / 2.0).clamp(40.0, 120.0);
        frame.inner_margin.left = side as i8;
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if theme::icon_button(ui, icon::BACK, "Indietro").clicked()
                    || ui.input(|i| i.key_pressed(egui::Key::Escape))
                {
                    self.message = None;
                    self.page = Page::Home;
                }
                ui.label(RichText::new("Impostazioni").font(theme::semibold(26.0)));
            });
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.set_max_width(600.0);
                self.settings_content(ui);
            });
        });
    }

    fn settings_content(&mut self, ui: &mut egui::Ui) {
        section(ui, "Connessione");
        ui.label(muted("Server relay, per collegarsi da internet con l'ID"));
        theme::field(ui, &mut self.relay_edit, "relay.tuodominio.it", false, 420.0);
        ui.label(muted("Password fissa, per entrare quando non c'è nessuno (almeno 8 caratteri)"));
        theme::field(ui, &mut self.fixed_edit, "Disattivata", true, 420.0);
        let (relay, fixed) = (self.relay_edit.trim().to_string(), self.fixed_edit.trim().to_string());
        let dirty = {
            let c = self.host.config.lock().unwrap();
            c.relay != relay || c.fixed_password != fixed
        };
        ui.horizontal(|ui| {
            if theme::primary(ui, dirty, "Salva").clicked() {
                if !fixed.is_empty() && fixed.len() < 8 {
                    self.message = Some(("La password fissa deve avere almeno 8 caratteri".into(), true));
                } else {
                    let mut c = self.host.config.lock().unwrap();
                    c.relay = relay;
                    c.fixed_password = fixed;
                    c.save();
                    drop(c);
                    self.host.reconnect_relay();
                    self.message = Some(("Salvato".into(), false));
                }
            }
            if let Some((text, error)) = &self.message {
                let color = if *error { egui::Color32::from_rgb(255, 128, 122) } else { theme::MUTED };
                ui.label(RichText::new(text).color(color));
            }
        });

        let mut c = self.host.config.lock().unwrap();
        let mut changed = false;
        changed |= theme::switch(
            ui,
            &mut c.direct,
            "Connessioni dirette",
            "Permette di entrare con l'indirizzo IP di questo PC",
        );

        section(ui, "Cosa può fare chi si collega");
        changed |= theme::switch(
            ui,
            &mut c.allow_input,
            "Usare mouse e tastiera",
            "Se spento può solo guardare lo schermo",
        );
        changed |= theme::switch(
            ui,
            &mut c.allow_clipboard,
            "Condividere gli appunti",
            "Il testo copiato passa da un PC all'altro",
        );
        changed |= theme::switch(
            ui,
            &mut c.allow_files,
            "Trasferire file",
            "Può inviare file e scaricarli da questo PC",
        );
        if changed {
            c.save();
        }
        drop(c);

        section(ui, "Sistema");
        if theme::switch(ui, &mut self.autostart, "Avvia con Windows", "Si apre quando accedi al tuo utente")
            && !system::set_autostart(self.autostart)
        {
            self.autostart = !self.autostart;
            self.message = Some(("Impossibile modificare l'avvio automatico".into(), true));
        }
        ui.add_space(16.0);
        ui.label(muted(format!("AstroDesk {}", env!("CARGO_PKG_VERSION"))).small());
    }
}
