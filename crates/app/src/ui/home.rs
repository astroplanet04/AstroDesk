//! Pagina iniziale: questo PC a sinistra, connessione e recenti a destra.

use super::i18n::t;
use super::theme::{self, icon, muted};
use super::{App, Page};
use crate::config::now;
use crate::viewer::parse_id;
use eframe::egui::{self, RichText};
use std::sync::atomic::Ordering;

fn pretty(target: &str) -> String {
    match parse_id(target) {
        Some(id) => format!("{} {} {}", &id[..3], &id[3..6], &id[6..]),
        None => target.to_string(),
    }
}

impl App {
    pub(super) fn home(&mut self, ctx: &egui::Context) {
        let side = egui::Frame::new().fill(theme::SURFACE).inner_margin(24);
        egui::SidePanel::left("questo-pc").exact_width(300.0).resizable(false).frame(side).show(ctx, |ui| {
            self.this_pc(ui);
        });
        let main = egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin {
            left: 40,
            right: 40,
            top: 32,
            bottom: 16,
        });
        egui::CentralPanel::default().frame(main).show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.set_max_width(560.0);
                self.connect_form(ui);
                ui.add_space(28.0);
                self.recents(ui);
            });
        });
    }

    fn this_pc(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add(egui::Image::new(&self.logo).fit_to_exact_size([32.0, 32.0].into()));
            ui.label(RichText::new("AstroDesk").font(theme::semibold(19.0)));
        });
        ui.add_space(28.0);
        ui.label(muted(t("ID di questo PC")));
        let id = self.host.shown_id();
        ui.horizontal(|ui| {
            ui.label(RichText::new(pretty(&id)).font(theme::semibold(31.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::icon_button(ui, icon::COPY, t("Copia ID")).clicked() {
                    ui.ctx().copy_text(id.clone());
                }
            });
        });
        ui.add_space(12.0);
        ui.label(muted(t("Password temporanea")));
        let password = self.host.temp_password.lock().unwrap().clone();
        ui.horizontal(|ui| {
            ui.label(RichText::new(&password).monospace().size(21.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::icon_button(ui, icon::COPY, t("Copia password")).clicked() {
                    ui.ctx().copy_text(password.clone());
                }
                if theme::icon_button(ui, icon::REFRESH, t("Genera una nuova password")).clicked() {
                    self.host.new_temp_password();
                }
            });
        });
        ui.label(muted(t("Cambia dopo ogni sessione.")).small());

        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
            if theme::labeled_button(ui, icon::SETTINGS, t("Impostazioni")).clicked() {
                self.message = None;
                self.page = Page::Settings;
            }
            ui.add_space(10.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            theme::status(
                ui,
                self.host.direct_ok.load(Ordering::SeqCst),
                &self.host.direct_status.lock().unwrap(),
            );
            theme::status(
                ui,
                self.host.relay_ok.load(Ordering::SeqCst),
                &self.host.relay_status.lock().unwrap(),
            );
        });
    }

    fn connect_form(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(t("Controlla un PC")).font(theme::semibold(26.0)));
        ui.add_space(8.0);
        let width = ui.available_width();
        ui.label(muted(t("ID o indirizzo IP")));
        let target = theme::field(ui, &mut self.target, t("123 456 789 oppure 192.168.1.20"), false, width);
        ui.label(muted(t("Password")));
        let field = theme::field(ui, &mut self.password, "", true, width);
        if std::mem::take(&mut self.focus_password) {
            field.request_focus();
        }
        let enter =
            (target.lost_focus() || field.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.checkbox(&mut self.save_password, muted(t("Ricorda la password (salvata cifrata)")).small());
        let busy = self.connecting.is_some();
        let ready = !busy && !self.target.trim().is_empty() && !self.password.is_empty();
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if theme::primary(ui, ready, t("Connetti")).clicked() || (enter && ready) {
                let (target, password) = (self.target.clone(), self.password.clone());
                self.connect(ui.ctx(), &target, &password);
            }
            if busy {
                ui.spinner();
                ui.label(muted(t("Connessione in corso")));
            } else if let Some((text, error)) = &self.message {
                let color = if *error { egui::Color32::from_rgb(255, 128, 122) } else { theme::MUTED };
                ui.add(egui::Label::new(RichText::new(super::i18n::dynamic(text)).color(color)).wrap());
            } else if parse_id(&self.target).is_some() && self.host.config.lock().unwrap().relay.is_empty() {
                ui.add(
                    egui::Label::new(muted(t("Per usare l'ID imposta un relay nelle Impostazioni"))).wrap(),
                );
            }
        });
    }

    fn recents(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(t("Recenti")).font(theme::semibold(17.0)));
        let list = self.host.config.lock().unwrap().recents.clone();
        if list.is_empty() {
            ui.label(muted(t("I PC a cui ti colleghi compaiono qui.")));
            return;
        }
        ui.spacing_mut().item_spacing.y = 2.0;
        for recent in list {
            let (rect, row) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 54.0), egui::Sense::click());
            let inside = ui.rect_contains_pointer(rect);
            if inside {
                ui.painter().rect_filled(rect, 8.0, theme::SURFACE);
            }
            let mut line = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(&recent.target)
                    .max_rect(rect.shrink2(egui::vec2(12.0, 6.0)))
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            let ui = &mut line;
            ui.label(RichText::new(icon::MONITOR).font(theme::icons(18.0)).color(theme::MUTED));
            ui.add_space(6.0);

            if let Some((_, name)) = self.renaming.as_mut().filter(|(t, _)| *t == recent.target) {
                let edit = theme::field(ui, name, t("Nome del PC"), false, 260.0);
                if !edit.has_focus() && !edit.lost_focus() {
                    edit.request_focus();
                }
                let done = theme::icon_button(ui, icon::DONE, t("Salva nome")).clicked();
                if done || edit.lost_focus() {
                    let mut c = self.host.config.lock().unwrap();
                    if let Some(r) = c.recents.iter_mut().find(|r| r.target == recent.target) {
                        r.name = name.trim().to_string();
                    }
                    c.save();
                    drop(c);
                    self.renaming = None;
                }
                continue;
            }

            let time = theme::ago(now().saturating_sub(recent.last));
            let time =
                if recent.secret.is_empty() { time } else { format!("{time}, {}", t("password salvata")) };
            let (title, note) = match recent.name.as_str() {
                "" => (pretty(&recent.target), time),
                name => (name.to_string(), format!("{}, {time}", pretty(&recent.target))),
            };
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(RichText::new(title).size(15.0));
                ui.label(muted(note).size(12.5));
            });
            if inside {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::icon_button(ui, icon::DELETE, t("Togli dai recenti")).clicked() {
                        let mut c = self.host.config.lock().unwrap();
                        c.recents.retain(|r| r.target != recent.target);
                        c.save();
                    }
                    if !recent.secret.is_empty() && ui.small_button(t("Dimentica password")).clicked() {
                        let mut c = self.host.config.lock().unwrap();
                        if let Some(r) = c.recents.iter_mut().find(|r| r.target == recent.target) {
                            r.secret.clear();
                        }
                        c.save();
                    }
                    if theme::icon_button(ui, icon::EDIT, t("Rinomina")).clicked() {
                        self.renaming = Some((recent.target.clone(), recent.name.clone()));
                    }
                });
            }
            if row.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                self.target = pretty(&recent.target);
                self.message = None;
                match recent.password() {
                    Some(pw) if self.connecting.is_none() => {
                        self.save_password = true;
                        self.connect(ui.ctx(), &recent.target, &pw);
                    }
                    _ => self.focus_password = true,
                }
            }
        }
    }
}
