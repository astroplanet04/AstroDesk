//! Stato dell'app: schermata iniziale, connessione in corso e sessione.

use crate::sessione::Sessione;
use crate::sistema::{self, Ingresso};
use crate::tr;
use astrodesk::ui::i18n::{dynamic, t};
use astrodesk::ui::theme::{self, muted};
use astrodesk::viewer::Session;
use eframe::egui::{self, Key, RichText};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};

const FILE: &str = "impostazioni.json";

/// Quello che resta tra un'apertura e l'altra. La password non si salva.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq)]
#[serde(default)]
struct Salvato {
    relay: String,
    destinazione: String,
}

pub struct App {
    dati: PathBuf,
    salvato: Salvato,
    /// com'è sul disco, per non riscrivere senza motivo
    su_disco: Salvato,
    password: String,
    vedi_password: bool,
    /// testo e true se è un errore
    messaggio: Option<(String, bool)>,
    in_corso: Option<Receiver<std::io::Result<Session>>>,
    sessione: Option<Sessione>,
    tastiera_chiesta: bool,
    tastiera_visibile: bool,
}

/// Margini coperti dal sistema, in punti.
pub(crate) fn margini(ctx: &egui::Context) -> egui::Margin {
    let (m, k) = (sistema::margini(), ctx.pixels_per_point());
    let punti = |px: f32| (px / k).ceil().clamp(0.0, 127.0) as i8;
    egui::Margin { left: punti(m.sinistra), right: punti(m.destra), top: punti(m.sopra), bottom: 0 }
}

/// Altezza coperta in basso, in punti: con la tastiera supera quello che entra in `Margin`.
pub(crate) fn sotto(ctx: &egui::Context) -> f32 {
    sistema::margini().sotto / ctx.pixels_per_point()
}

impl App {
    pub fn new(ctx: &egui::Context, dati: PathBuf) -> Self {
        theme::apply(ctx);
        // Bersagli comodi per le dita
        ctx.style_mut(|s| {
            s.spacing.interact_size.y = 44.0;
            s.spacing.button_padding = egui::vec2(14.0, 10.0);
        });
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        sistema::collega(ctx);
        let salvato: Salvato = std::fs::read(dati.join(FILE))
            .ok()
            .and_then(|d| serde_json::from_slice(&d).ok())
            .unwrap_or_default();
        Self {
            dati,
            su_disco: salvato.clone(),
            salvato,
            password: String::new(),
            vedi_password: false,
            messaggio: None,
            in_corso: None,
            sessione: None,
            tastiera_chiesta: false,
            tastiera_visibile: false,
        }
    }

    fn salva(&mut self) {
        if self.salvato == self.su_disco {
            return;
        }
        let testo = serde_json::to_vec_pretty(&self.salvato).unwrap_or_default();
        let _ = std::fs::create_dir_all(&self.dati);
        match std::fs::write(self.dati.join(FILE), testo) {
            Ok(()) => self.su_disco = self.salvato.clone(),
            Err(e) => eprintln!("impostazioni non salvate: {e}"),
        }
    }

    pub fn connetti(&mut self, ctx: &egui::Context, destinazione: &str, password: &str) {
        if self.in_corso.is_some() || destinazione.trim().is_empty() {
            return;
        }
        self.salvato.destinazione = destinazione.trim().to_string();
        self.salva();
        self.messaggio = None;
        let (tx, rx) = channel();
        self.in_corso = Some(rx);
        let (dove, password) = (self.salvato.destinazione.clone(), password.to_string());
        let (relay, cartella) = (self.salvato.relay.trim().to_string(), self.dati.join("Download"));
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let sveglia = ctx.clone();
            let esito =
                Session::connect(&dove, &password, &relay, cartella, move || sveglia.request_repaint());
            // Se nel frattempo si è annullato, la sessione si chiude da sola
            let _ = tx.send(esito);
            ctx.request_repaint();
        });
    }

    pub fn in_sessione(&self) -> bool {
        self.sessione.is_some()
    }

    /// Prima di ogni fotogramma: fuori dalla sessione il testo digitato va ai campi di egui.
    pub fn ingressi(&mut self, raw: &mut egui::RawInput) {
        if self.sessione.is_some() {
            return;
        }
        // Tastiera fisica: winit su Android dà i tasti ma non il testo
        if cfg!(target_os = "android") {
            let testi: Vec<egui::Event> = raw
                .events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key { key, pressed: true, modifiers: m, .. } if !m.ctrl && !m.alt => {
                        let nome = if *key == Key::Space { " " } else { key.symbol_or_name() };
                        (nome.chars().count() == 1 && nome.is_ascii()).then(|| {
                            egui::Event::Text(if m.shift { nome.into() } else { nome.to_ascii_lowercase() })
                        })
                    }
                    _ => None,
                })
                .collect();
            raw.events.extend(testi);
        }
        let tasto = |key, pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        for i in sistema::prendi() {
            match i {
                Ingresso::Testo(testo) => {
                    for (n, riga) in testo.split('\n').enumerate() {
                        if n > 0 {
                            raw.events.extend([tasto(Key::Enter, true), tasto(Key::Enter, false)]);
                        }
                        if !riga.is_empty() {
                            raw.events.push(egui::Event::Text(riga.into()));
                        }
                    }
                }
                Ingresso::Indietro => sistema::in_secondo_piano(),
                Ingresso::Cancella(n) => {
                    for _ in 0..n {
                        raw.events.extend([tasto(Key::Backspace, true), tasto(Key::Backspace, false)]);
                    }
                }
            }
        }
    }

    pub fn mostra(&mut self, ctx: &egui::Context) {
        match self.in_corso.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(Ok(s))) => {
                self.in_corso = None;
                self.password.clear();
                ctx.memory_mut(|m| m.stop_text_input());
                // Il testo rimasto in coda non deve finire sul PC
                sistema::prendi();
                sistema::schermo_intero(true);
                self.sessione = Some(Sessione::new(s));
            }
            Some(Ok(Err(e))) => {
                self.in_corso = None;
                self.messaggio = Some((e.to_string(), true));
            }
            Some(Err(TryRecvError::Disconnected)) => self.in_corso = None,
            _ => {}
        }

        if let Some(s) = &mut self.sessione {
            if let Some(fine) = s.mostra(ctx) {
                self.sessione = None;
                self.messaggio = Some(fine);
                sistema::schermo_intero(false);
                ctx.request_repaint();
            }
        } else {
            self.iniziale(ctx);
        }
        self.gestisci_tastiera(ctx);
    }

    /// La tastiera segue i campi di testo e il pulsante della sessione.
    fn gestisci_tastiera(&mut self, ctx: &egui::Context) {
        let visibile = sistema::margini().tastiera;
        if self.tastiera_visibile && !visibile && self.tastiera_chiesta {
            // Chiusa dall'utente con Indietro
            self.tastiera_chiesta = false;
            ctx.memory_mut(|m| m.stop_text_input());
            if let Some(s) = &mut self.sessione {
                s.tastiera = false;
            }
        }
        self.tastiera_visibile = visibile;
        let serve = match &self.sessione {
            Some(s) => s.tastiera,
            None => ctx.wants_keyboard_input(),
        };
        if serve != self.tastiera_chiesta {
            self.tastiera_chiesta = serve;
            sistema::tastiera(serve);
        }
    }

    fn iniziale(&mut self, ctx: &egui::Context) {
        let mut m = margini(ctx);
        m.left = m.left.saturating_add(20);
        m.right = m.right.saturating_add(20);
        egui::TopBottomPanel::bottom("coperto")
            .exact_height(sotto(ctx))
            .frame(egui::Frame::new().fill(theme::BG))
            .show_separator_line(false)
            .show(ctx, |_| {});
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::BG).inner_margin(m)).show(
            ctx,
            |ui| {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    let largo = ui.available_width().min(420.0);
                    ui.vertical_centered(|ui| {
                        ui.set_max_width(largo);
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| self.modulo(ui));
                    });
                });
            },
        );
    }

    fn modulo(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let occupato = self.in_corso.is_some();
        ui.add_space(36.0);
        ui.label(RichText::new("AstroDesk").font(theme::semibold(30.0)).color(theme::ACCENT));
        ui.label(muted(t("Controlla un PC")).size(16.0));
        ui.add_space(20.0);

        let largo = ui.available_width() - 24.0;
        let mut invio = false;
        let mut campo =
            |ui: &mut egui::Ui, titolo: &str, testo: &mut String, esempio: &str, segreto: bool| {
                ui.label(muted(titolo));
                let r =
                    ui.add_enabled_ui(!occupato, |ui| theme::field(ui, testo, esempio, segreto, largo)).inner;
                if r.gained_focus() {
                    r.scroll_to_me(Some(egui::Align::Center));
                }
                invio |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                ui.add_space(8.0);
            };
        campo(
            ui,
            t("ID, indirizzo IP o codice di invito"),
            &mut self.salvato.destinazione,
            "123 456 789 / 192.168.1.20",
            false,
        );
        campo(ui, t("Password"), &mut self.password, "", !self.vedi_password);
        ui.checkbox(&mut self.vedi_password, tr("Mostra la password", "Show password"));
        ui.add_space(8.0);
        let relay = tr("Server relay (facoltativo)", "Relay server (optional)");
        campo(ui, relay, &mut self.salvato.relay, "relay.example.com", false);
        ui.add_space(8.0);

        if occupato {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(t("Connessione in corso"));
                if ui.button(tr("Annulla", "Cancel")).clicked() {
                    self.in_corso = None;
                }
            });
            // Con un codice di invito l'altro PC potrebbe dover bussare verso il telefono
            if let Some(risposta) = astrodesk::wan::reply_code() {
                ui.add_space(8.0);
                ui.label(muted(t(
                    "Se non si collega entro pochi secondi, manda questo codice di risposta all'altro PC: va incollato sotto il suo codice di invito.",
                )));
                ui.add(egui::Label::new(RichText::new(&risposta).monospace()).wrap());
                if ui.button(t("Copia codice")).clicked() {
                    ui.ctx().copy_text(risposta.clone());
                }
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(400));
        } else {
            let pronto = !self.salvato.destinazione.trim().is_empty() && !self.password.trim().is_empty();
            let testo = RichText::new(t("Connetti")).font(theme::semibold(17.0));
            let (fondo, colore) =
                if pronto { (theme::ACCENT, theme::ON_ACCENT) } else { (theme::RAISED, theme::MUTED) };
            let pulsante = egui::Button::new(testo.color(colore)).fill(fondo).stroke(egui::Stroke::NONE);
            let premuto =
                ui.add_enabled(pronto, pulsante.min_size([ui.available_width(), 50.0].into())).clicked();
            if pronto && (premuto || invio) {
                self.salva();
                let (dove, password) = (self.salvato.destinazione.clone(), self.password.clone());
                self.connetti(&ctx, &dove, &password);
            }
        }
        if let Some((testo, errore)) = &self.messaggio {
            ui.add_space(12.0);
            let colore = if *errore { egui::Color32::from_rgb(255, 128, 122) } else { theme::MUTED };
            ui.add(egui::Label::new(RichText::new(dynamic(testo)).color(colore)).wrap());
        }
        ui.add_space(24.0);
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
        self.ingressi(raw);
    }

    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.mostra(ctx);
    }
}
