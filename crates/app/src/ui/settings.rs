//! Pagina delle impostazioni. Gli interruttori si applicano subito.

use super::i18n::{fill, t};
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
                if theme::icon_button(ui, icon::BACK, t("Indietro")).clicked()
                    || ui.input(|i| i.key_pressed(egui::Key::Escape))
                {
                    self.message = None;
                    self.page = Page::Home;
                }
                ui.label(RichText::new(t("Impostazioni")).font(theme::semibold(26.0)));
            });
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.set_max_width(600.0);
                self.settings_content(ui);
            });
        });
    }

    /// Installa o rimuove il servizio (chiede l'amministratore, in un thread).
    #[cfg(windows)]
    fn service_switch(&mut self, ui: &mut egui::Ui) {
        if let Some(job) = self.service_job.take_if(|j| j.is_finished()) {
            let result = job.join().unwrap_or_else(|_| Err("errore interno".into()));
            self.service_on = crate::service::is_installed();
            self.message = Some(match result {
                Ok(()) if self.service_on => (t("Servizio installato").into(), false),
                Ok(()) => (t("Servizio rimosso").into(), false),
                Err(e) => (format!("Servizio non modificato: {e}"), true),
            });
        }
        let busy = self.service_job.is_some();
        let mut on = self.service_on;
        ui.add_enabled_ui(!busy, |ui| {
            if theme::switch(
                ui,
                &mut on,
                t("Servizio per l'accesso non presidiato"),
                t("Schermata di blocco, UAC e accesso prima del login (chiede l'amministratore)"),
            ) {
                let arg = if on { "--install-service" } else { "--uninstall-service" };
                self.service_job = Some(std::thread::spawn(move || {
                    crate::service::run_elevated(&[arg]).map_err(|e| {
                        // l'exe elevato lascia il motivo vero in un file
                        std::fs::read_to_string(crate::agent::error_file()).unwrap_or(e)
                    })
                }));
            }
        });
        if busy {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
        }
    }

    fn settings_content(&mut self, ui: &mut egui::Ui) {
        section(ui, t("Connessione"));
        ui.label(muted(t("Server relay (facoltativo): se impostato si prova prima della rete P2P")));
        theme::field(ui, &mut self.relay_edit, "relay.tuodominio.it", false, 420.0);
        ui.label(muted(t("Password fissa, per entrare quando non c'è nessuno (almeno 8 caratteri)")));
        theme::field(ui, &mut self.fixed_edit, t("Disattivata"), true, 420.0);
        let (relay, fixed) = (self.relay_edit.trim().to_string(), self.fixed_edit.trim().to_string());
        let dirty = {
            let c = self.host.config.lock().unwrap();
            c.relay != relay || c.fixed_password != fixed
        };
        ui.horizontal(|ui| {
            if theme::primary(ui, dirty, t("Salva")).clicked() {
                if !fixed.is_empty() && fixed.len() < 8 {
                    self.message = Some((t("La password fissa deve avere almeno 8 caratteri").into(), true));
                } else {
                    let mut c = self.host.config.lock().unwrap();
                    c.relay = relay;
                    c.fixed_password = fixed;
                    c.save();
                    drop(c);
                    self.host.reconnect_relay();
                    self.message = Some((t("Salvato").into(), false));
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
            t("Connessioni dirette"),
            t("Permette di entrare con l'indirizzo IP di questo PC"),
        );

        changed |= theme::switch(
            ui,
            &mut c.p2p,
            t("Collegamento diretto P2P"),
            t("Serve per usare l'ID senza relay. L'altro PC vede il tuo IP pubblico"),
        );

        changed |= theme::switch(
            ui,
            &mut c.ask_approval,
            t("Chiedi conferma prima di ogni accesso"),
            t("Con la password temporanea decidi tu chi entra. Con quella fissa si entra subito"),
        );

        section(ui, t("Cosa può fare chi si collega"));
        changed |= theme::switch(
            ui,
            &mut c.allow_input,
            t("Usare mouse e tastiera"),
            t("Se spento può solo guardare lo schermo"),
        );
        changed |= theme::switch(
            ui,
            &mut c.allow_clipboard,
            t("Condividere gli appunti"),
            t("Il testo copiato passa da un PC all'altro"),
        );
        changed |= theme::switch(
            ui,
            &mut c.allow_files,
            t("Trasferire file"),
            t("Può inviare file e scaricarli da questo PC"),
        );
        if changed {
            c.save();
        }
        drop(c);

        self.trusted_devices(ui);

        section(ui, t("Sistema"));
        {
            let mut c = self.host.config.lock().unwrap();
            if !cfg!(target_os = "linux")
                && theme::switch(
                    ui,
                    &mut c.keep_in_tray,
                    t("Resta attivo nell'area di notifica"),
                    t("Chiudendo la finestra AstroDesk continua a ricevere connessioni"),
                )
            {
                c.save();
            }
            // scelta della lingua: vale subito, senza riavvio
            ui.horizontal(|ui| {
                ui.label(t("Lingua"));
                let names = [("", t("Automatica")), ("it", "Italiano"), ("en", "English")];
                let current = names.iter().find(|n| n.0 == c.language).map_or(names[0].1, |n| n.1);
                egui::ComboBox::from_id_salt("lingua").selected_text(current).show_ui(ui, |ui| {
                    for (code, name) in names {
                        if ui.selectable_label(c.language == code, name).clicked() && c.language != code {
                            c.language = code.to_string();
                            super::i18n::set(code);
                            c.save();
                        }
                    }
                });
            });
            ui.add_space(6.0);
        }
        if theme::switch(
            ui,
            &mut self.autostart,
            t("Avvia con Windows"),
            t("Si apre quando accedi al tuo utente"),
        ) && !system::set_autostart(self.autostart)
        {
            self.autostart = !self.autostart;
            self.message = Some((t("Impossibile modificare l'avvio automatico").into(), true));
        }
        #[cfg(windows)]
        self.service_switch(ui);
        ui.add_space(16.0);
        ui.label(muted(format!("AstroDesk {}", env!("CARGO_PKG_VERSION"))).small());
    }
}

impl App {
    /// Dispositivi con accesso sempre attivo: entrano senza conferma finché non li revochi.
    fn trusted_devices(&mut self, ui: &mut egui::Ui) {
        section(ui, t("Accesso sempre attivo"));
        let devices = self.host.config.lock().unwrap().trusted.clone();
        if devices.is_empty() {
            ui.add(
                egui::Label::new(muted(t(
                    "Nessun dispositivo. Quando qualcuno chiede di collegarsi scegli «Accetta sempre»: potrà tornare quando vuole senza conferma.",
                )))
                .wrap(),
            );
            return;
        }
        ui.spacing_mut().item_spacing.y = 2.0;
        for d in &devices {
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 50.0), egui::Sense::hover());
            let mut line = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(&d.id)
                    .max_rect(rect.shrink2(egui::vec2(4.0, 4.0)))
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            line.label(RichText::new(icon::MONITOR).font(theme::icons(18.0)).color(theme::ACCENT));
            line.add_space(6.0);
            let now = crate::config::now();
            let mut note = fill("aggiunto {}", &[&theme::ago(now.saturating_sub(d.added))]);
            if d.last > 0 {
                note = format!(
                    "{note}, {}",
                    fill("ultimo accesso {}", &[&theme::ago(now.saturating_sub(d.last))])
                );
            }
            let name = if d.name.trim().is_empty() { t("Dispositivo senza nome") } else { d.name.as_str() };
            line.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(t("Revoca")).on_hover_text(t("Dovrà di nuovo inserire la password")).clicked() {
                    self.host.revoke(&d.id);
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.add(egui::Label::new(RichText::new(name).size(15.0)).truncate());
                        ui.label(muted(note).size(12.5));
                    });
                });
            });
        }
        ui.add_space(4.0);
        // Funziona solo con AstroDesk acceso: avvio con il sistema e chiusura nell'area di notifica
        let tray = self.host.config.lock().unwrap().keep_in_tray || cfg!(target_os = "linux");
        if self.autostart && tray {
            ui.add(
                egui::Label::new(
                    muted(t(
                        "AstroDesk parte con il sistema e chiudendo la finestra resta attivo in background: questi dispositivi possono collegarsi in qualunque momento.",
                    ))
                    .small(),
                )
                .wrap(),
            );
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(t("Con AstroDesk chiuso questi dispositivi non possono collegarsi."))
                        .color(theme::ACCENT),
                );
                if ui.button(t("Resta sempre attivo")).clicked() {
                    self.keep_running();
                }
            });
        }
        #[cfg(windows)]
        if !self.service_on {
            ui.add(
                egui::Label::new(
                    muted(t(
                        "Per collegarti anche prima dell'accesso a Windows attiva il servizio qui sotto.",
                    ))
                    .small(),
                )
                .wrap(),
            );
        }
    }
}
