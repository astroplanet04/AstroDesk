//! Desktop remoto a schermo intero: immagine, gesti, tastiera e barra dei comandi.

use crate::app::{margini, sotto};
use crate::gesti::{Azione, Gesti};
use crate::sistema::{self, Ingresso};
use crate::{tasti, tr};
use astro_protocol::{Hello, Monitor, Msg};
use astrodesk::input::keys::{self, Scan};
use astrodesk::ui::i18n::{dynamic, fill, t};
use astrodesk::ui::theme::{self, muted};
use astrodesk::viewer::{Event, Session};
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Vec2};
use std::collections::HashSet;
use std::time::{Duration, Instant};

const ZOOM_MASSIMO: f32 = 8.0;
/// Unità di rotella per punto di scorrimento (120 = uno scatto).
const ROTELLA: f32 = 3.0;
const MODIFICATORI: [(&str, Scan); 4] =
    [("Ctrl", keys::CTRL), ("Alt", keys::ALT), ("Shift", keys::SHIFT), ("Win", tasti::WIN)];
const SPECIALI: [(&str, Scan); 7] = [
    ("Esc", tasti::ESC),
    ("Tab", tasti::TAB),
    ("Del", tasti::CANC),
    ("⬅", (0x4B, true)),
    ("⬆", (0x48, true)),
    ("⬇", (0x50, true)),
    ("➡", (0x4D, true)),
];

pub(crate) struct Sessione {
    rete: Session,
    immagine: Option<egui::TextureHandle>,
    monitor: Vec<Monitor>,
    attuale: usize,
    qualita: u8,
    avviso: Option<(String, Instant)>,
    puo_usare: bool,
    in_attesa: bool,
    remoto: Option<Hello>,
    gesti: Gesti,
    /// il tasto sinistro è giù sul PC remoto
    premuto: bool,
    zoom: f32,
    spostamento: Vec2,
    /// rotella non ancora inviata, sotto l'unità
    resto: Vec2,
    pub tastiera: bool,
    /// modificatori scelti dalla riga dei tasti, valgono per il prossimo tasto
    modificatori: [bool; 4],
    /// tasti giù della tastiera fisica
    giu: HashSet<Scan>,
    barra: bool,
    attivo: bool,
}

/// Rettangolo dell'immagine: intera e centrata, poi ingrandita. Corregge lo spostamento
/// perché non si possa portare l'immagine fuori dallo schermo.
fn riquadro(spazio: Rect, [w, h]: [usize; 2], zoom: f32, spostamento: &mut Vec2) -> Rect {
    let scala = (spazio.width() / w as f32).min(spazio.height() / h as f32) * zoom;
    let lato = egui::vec2(w as f32, h as f32) * scala;
    let massimo = ((lato - spazio.size()) / 2.0).max(Vec2::ZERO);
    *spostamento = spostamento.clamp(-massimo, massimo);
    Rect::from_center_size(spazio.center() + *spostamento, lato)
}

/// Coordinate 0..=65535 sul monitor remoto.
fn remote(r: Rect, p: Pos2) -> (u16, u16) {
    let x = ((p.x - r.left()) / r.width()).clamp(0.0, 1.0);
    let y = ((p.y - r.top()) / r.height()).clamp(0.0, 1.0);
    ((x * 65535.0) as u16, (y * 65535.0) as u16)
}

impl Sessione {
    pub fn new(rete: Session) -> Self {
        Self {
            rete,
            immagine: None,
            monitor: Vec::new(),
            attuale: 0,
            qualita: 65,
            avviso: None,
            puo_usare: true,
            in_attesa: false,
            remoto: None,
            gesti: Gesti::default(),
            premuto: false,
            zoom: 1.0,
            spostamento: Vec2::ZERO,
            resto: Vec2::ZERO,
            tastiera: false,
            modificatori: [false; 4],
            giu: HashSet::new(),
            barra: true,
            attivo: true,
        }
    }

    fn avvisa(&mut self, testo: String) {
        self.avviso = Some((testo, Instant::now()));
    }

    /// Applica quello che è arrivato dalla rete. Ritorna il motivo se la sessione è finita.
    fn ricevi(&mut self, ctx: &egui::Context) -> Option<String> {
        let mut chiusa = None;
        let eventi = std::mem::take(&mut *self.rete.events.lock().unwrap());
        // Dei fotogrammi interi arrivati insieme si disegna solo l'ultimo
        let ultimo = eventi.iter().rposition(|e| matches!(e, Event::Frame(f) if f.is_full()));
        for (n, evento) in eventi.into_iter().enumerate() {
            match evento {
                Event::Frame(_) if ultimo.is_some_and(|u| n < u) => {}
                Event::Frame(f) => {
                    let lato = [f.width, f.height];
                    if f.width.max(f.height) > ctx.input(|i| i.max_texture_side) {
                        self.avvisa(
                            tr(
                                "Schermo troppo grande per questo telefono",
                                "This screen is too large for this phone",
                            )
                            .into(),
                        );
                    } else {
                        if self.immagine.as_ref().is_none_or(|i| i.size() != lato) {
                            let nera = egui::ColorImage::new(lato, Color32::BLACK);
                            self.immagine =
                                Some(ctx.load_texture("remoto", nera, egui::TextureOptions::LINEAR));
                            (self.zoom, self.spostamento) = (1.0, Vec2::ZERO);
                        }
                        if let Some(i) = self.immagine.as_mut() {
                            for p in f.patches {
                                i.set_partial([p.x, p.y], p.image, egui::TextureOptions::LINEAR);
                            }
                        }
                    }
                }
                Event::Monitors(elenco, attuale) => {
                    self.monitor = elenco;
                    self.attuale = attuale;
                }
                Event::Notice(testo) => self.avvisa(testo),
                Event::Chat(testo) => self.avvisa(format!("Chat: {testo}")),
                Event::Permissions { input, .. } => {
                    self.puo_usare = input;
                    self.tastiera &= input;
                }
                Event::Waiting => self.in_attesa = true,
                Event::Accepted => self.in_attesa = false,
                Event::Hello(h) => self.remoto = Some(h),
                Event::Trusted(_) | Event::Found(..) => {}
                Event::Dir(..) => {}
                Event::Closed(motivo) => chiusa = Some(motivo),
            }
        }
        chiusa
    }

    /// Disegna tutto. Ritorna messaggio e true se è un errore quando la sessione finisce.
    pub fn mostra(&mut self, ctx: &egui::Context) -> Option<(String, bool)> {
        let mut fine = self.ricevi(ctx).map(|m| (m, true));
        self.scrivi(ctx);

        let m = margini(ctx);
        if self.barra {
            let mut bordo = m;
            bordo.left = bordo.left.saturating_add(10);
            bordo.right = bordo.right.saturating_add(10);
            bordo.top = bordo.top.saturating_add(8);
            bordo.bottom = 8;
            let cornice = egui::Frame::new().fill(theme::SURFACE).inner_margin(bordo);
            if egui::TopBottomPanel::top("barra").frame(cornice).show(ctx, |ui| self.comandi(ui)).inner {
                fine = Some(("Sessione terminata".into(), false));
            }
        }
        // Sotto la tastiera (o la barra di sistema) non si disegna niente
        egui::TopBottomPanel::bottom("coperto")
            .exact_height(sotto(ctx))
            .frame(egui::Frame::new().fill(Color32::BLACK))
            .show_separator_line(false)
            .show(ctx, |_| {});
        if self.tastiera {
            let cornice = egui::Frame::new().fill(theme::SURFACE).inner_margin(egui::Margin {
                left: m.left.saturating_add(8),
                right: m.right.saturating_add(8),
                top: 6,
                bottom: 6,
            });
            egui::TopBottomPanel::bottom("tasti").frame(cornice).show(ctx, |ui| self.riga_tasti(ui));
        }
        let lati = egui::Margin { left: m.left, right: m.right, top: 0, bottom: 0 };
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Color32::BLACK).inner_margin(lati))
            .show(ctx, |ui| self.schermo(ui));
        if !self.barra {
            let angolo = [-(m.right as f32) - 10.0, m.top as f32 + 10.0];
            egui::Area::new("apri-barra".into()).anchor(egui::Align2::RIGHT_TOP, angolo).show(ctx, |ui| {
                let simbolo = egui::Button::new(RichText::new("☰").size(20.0))
                    .fill(theme::SURFACE.gamma_multiply(0.75))
                    .min_size([46.0, 46.0].into());
                if ui.add(simbolo).clicked() {
                    self.barra = true;
                }
            });
        }
        self.messaggio(ctx);

        // App in secondo piano: niente tasti incastrati sul PC
        let attivo = ctx.input(|i| i.focused);
        if self.attivo && !attivo {
            self.gesti = Gesti::default();
            self.premuto = false;
            self.giu.clear();
            self.rete.send(Msg::ReleaseAll);
        }
        self.attivo = attivo;
        if self.barra || self.avviso.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        fine
    }

    /// Barra dei comandi. True se si vuole chiudere la sessione.
    fn comandi(&mut self, ui: &mut egui::Ui) -> bool {
        let mut chiudi = false;
        ui.horizontal_wrapped(|ui| {
            let rosso = Color32::from_rgb(255, 128, 122);
            chiudi = ui.button(RichText::new(t("Disconnetti")).color(rosso)).clicked();
            if self.puo_usare {
                if ui.selectable_label(self.tastiera, tr("Tastiera", "Keyboard")).clicked() {
                    self.tastiera = !self.tastiera;
                }
                if ui.button(t("Ctrl+Alt+Canc")).clicked() {
                    self.rete.send(Msg::SecureAttention);
                }
            } else {
                ui.label(RichText::new(t("Solo visione")).color(theme::ACCENT));
            }
            // Un tocco passa allo schermo o alla qualità successiva
            if self.monitor.len() > 1 && ui.button(fill("Schermo {}", &[&(self.attuale + 1)])).clicked() {
                let prossimo = (self.attuale + 1) % self.monitor.len();
                self.rete.send(Msg::SelectMonitor(prossimo));
            }
            let livelli = [("Veloce", 40u8), ("Bilanciata", 65), ("Nitida", 88)];
            let i = livelli.iter().position(|l| l.1 == self.qualita).unwrap_or(1);
            if ui.button(fill("Qualità: {}", &[&t(livelli[i].0).to_lowercase()])).clicked() {
                self.qualita = livelli[(i + 1) % livelli.len()].1;
                self.rete.send(Msg::Quality(self.qualita));
            }
            if self.remoto.as_ref().is_some_and(|h| h.audio) {
                let acceso = self.rete.audio_on();
                if ui.selectable_label(acceso, t("Audio")).clicked() {
                    self.rete.set_audio(!acceso);
                }
            }
            if ui.button(tr("Nascondi", "Hide")).clicked() {
                self.barra = false;
            }
            let s = *self.rete.stats.lock().unwrap();
            ui.label(muted(format!("{} fps  {} ms  {}", s.fps, s.ping_ms, self.rete.link)).size(12.5));
        });
        chiudi
    }

    fn riga_tasti(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().button_padding.x = 10.0;
        ui.spacing_mut().item_spacing = egui::vec2(5.0, 5.0);
        ui.horizontal_wrapped(|ui| {
            for (i, (nome, tasto)) in MODIFICATORI.into_iter().enumerate() {
                if ui.selectable_label(self.modificatori[i], nome).clicked() {
                    self.modificatori[i] = !self.modificatori[i];
                    // Win toccato due volte apre il menu Start
                    if tasto == tasti::WIN && !self.modificatori[i] {
                        self.batti(&[(tasto, true), (tasto, false)]);
                    }
                }
            }
            for (nome, tasto) in SPECIALI {
                if ui.button(nome).clicked() {
                    self.batti(&[(tasto, true), (tasto, false)]);
                }
            }
        });
    }

    fn tasto(&self, (scan, extended): Scan, down: bool) {
        self.rete.send(Msg::Key { scan, extended, down });
    }

    /// Manda i tasti tenendo giù i modificatori scelti, che poi si spengono.
    fn batti(&mut self, sequenza: &[(Scan, bool)]) {
        let scelti = std::mem::take(&mut self.modificatori);
        let tenuti: Vec<Scan> =
            MODIFICATORI.iter().zip(scelti).filter(|(_, s)| *s).map(|((_, tasto), _)| *tasto).collect();
        tenuti.iter().for_each(|&k| self.tasto(k, true));
        sequenza.iter().for_each(|&(k, giu)| self.tasto(k, giu));
        tenuti.iter().rev().for_each(|&k| self.tasto(k, false));
    }

    /// Testo della tastiera virtuale e tasti di quella fisica.
    fn scrivi(&mut self, ctx: &egui::Context) {
        let mut ingressi = sistema::prendi();
        // Indietro mostra o nasconde la barra: uscire per sbaglio chiuderebbe la sessione
        ingressi.retain(|i| {
            let indietro = *i == Ingresso::Indietro;
            self.barra ^= indietro;
            !indietro
        });
        if !self.puo_usare || self.in_attesa {
            return;
        }
        let windows = self.remoto.as_ref().is_none_or(|h| h.os == "windows");
        for ingresso in ingressi {
            match ingresso {
                Ingresso::Indietro => {}
                Ingresso::Cancella(n) => {
                    for _ in 0..n {
                        self.batti(&[(tasti::CANCELLA, true), (tasti::CANCELLA, false)]);
                    }
                }
                Ingresso::Testo(testo) => {
                    for c in testo.chars() {
                        let scorciatoia = self.modificatori.contains(&true);
                        match tasti::scrivi(c, windows, scorciatoia) {
                            Some(sequenza) => self.batti(&sequenza),
                            None => self.avvisa(format!(
                                "{} {c}",
                                tr("Carattere non supportato:", "Unsupported character:")
                            )),
                        }
                    }
                }
            }
        }

        let (eventi, m) = ctx.input(|i| (i.events.clone(), i.modifiers));
        for (tasto, giu) in keys::modifiers(m) {
            self.fisico(tasto, giu);
        }
        for e in eventi {
            if let egui::Event::Key { key, physical_key, pressed, .. } = e {
                if let Some(tasto) = keys::from_egui(physical_key.unwrap_or(key)) {
                    self.fisico(tasto, pressed);
                }
            }
        }
    }

    fn fisico(&mut self, tasto: Scan, giu: bool) {
        // Niente pressioni doppie né rilasci di tasti mai premuti
        if (giu && self.giu.insert(tasto)) || (!giu && self.giu.remove(&tasto)) {
            self.tasto(tasto, giu);
        }
    }

    fn schermo(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if self.in_attesa {
            ui.centered_and_justified(|ui| {
                let testo = t("In attesa che l'utente del PC remoto accetti la connessione…");
                ui.add(egui::Label::new(muted(testo).size(17.0)).wrap());
            });
            return;
        }
        let Some((id, lato)) = self.immagine.as_ref().map(|i| (i.id(), i.size())) else {
            ui.centered_and_justified(|ui| ui.spinner());
            return;
        };
        let spazio = ui.available_rect_before_wrap();
        self.dita(&ctx, spazio, lato);
        let r = riquadro(spazio, lato, self.zoom, &mut self.spostamento);
        let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter().with_clip_rect(spazio).image(id, r, uv, Color32::WHITE);
    }

    fn dita(&mut self, ctx: &egui::Context, spazio: Rect, lato: [usize; 2]) {
        let (eventi, ora) = ctx.input(|i| (i.events.clone(), i.time));
        let mut azioni = Vec::new();
        for e in eventi {
            let egui::Event::Touch { id, phase, pos, .. } = e else { continue };
            // Un gesto comincia solo sull'immagine, non sui pulsanti che le stanno sopra
            let libero = || {
                spazio.contains(pos)
                    && ctx.layer_id_at(pos).is_none_or(|l| l.order == egui::Order::Background)
            };
            if phase != egui::TouchPhase::Start || libero() {
                self.gesti.tocco(id.0, phase, pos, ora, &mut azioni);
            }
        }
        if let Some(tra) = self.gesti.tempo(ora, &mut azioni) {
            ctx.request_repaint_after(Duration::from_secs_f64(tra));
        }
        for azione in azioni {
            self.esegui(azione, spazio, lato);
        }
    }

    fn esegui(&mut self, azione: Azione, spazio: Rect, lato: [usize; 2]) {
        let r = riquadro(spazio, lato, self.zoom, &mut self.spostamento);
        let tasto = |button, down, p| {
            let (x, y) = remote(r, p);
            self.rete.send(Msg::MouseButton { button, down, x, y });
        };
        let muovi = |p| {
            let (x, y) = remote(r, p);
            self.rete.send(Msg::MouseMove { x, y });
        };
        match azione {
            // Lo zoom è solo sul telefono: vale anche in sola visione
            Azione::Zoom(centro, fattore, mosso) => {
                let nuovo = (self.zoom * fattore).clamp(1.0, ZOOM_MASSIMO);
                // Il punto che stava sotto le dita ci resta
                let vero = nuovo / self.zoom;
                let c = centro + (r.center() - (centro - mosso)) * vero;
                self.zoom = nuovo;
                self.spostamento = c - spazio.center();
            }
            _ if !self.puo_usare => {}
            Azione::Click(p) | Azione::ClickDestro(p) if r.contains(p) => {
                let b = matches!(azione, Azione::ClickDestro(_)) as u8;
                muovi(p);
                tasto(b, true, p);
                tasto(b, false, p);
            }
            Azione::Giu(p) if r.contains(p) => {
                muovi(p);
                tasto(0, true, p);
                self.premuto = true;
            }
            Azione::Muovi(p) if self.premuto => muovi(p),
            Azione::Su(p) if self.premuto => {
                tasto(0, false, p);
                self.premuto = false;
            }
            Azione::Scorri(p, d) if r.contains(p) => {
                // La rotella agisce sotto il cursore
                muovi(p);
                self.resto += egui::vec2(-d.x, d.y) * ROTELLA;
                let intero = egui::vec2(self.resto.x.trunc(), self.resto.y.trunc());
                self.resto -= intero;
                if intero != Vec2::ZERO {
                    self.rete.send(Msg::Wheel { dx: intero.x as i32, dy: intero.y as i32 });
                }
            }
            _ => {}
        }
    }

    /// Avviso in basso, sparisce da solo.
    fn messaggio(&mut self, ctx: &egui::Context) {
        if self.avviso.as_ref().is_some_and(|a| a.1.elapsed() > Duration::from_secs(6)) {
            self.avviso = None;
        }
        let Some((testo, _)) = &self.avviso else { return };
        let largo = ctx.screen_rect().width() - 48.0;
        egui::Area::new("messaggio".into())
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -24.0 - sotto(ctx)])
            .interactable(false)
            .show(ctx, |ui| {
                ui.set_max_width(largo);
                egui::Frame::new()
                    .fill(theme::RAISED)
                    .stroke(egui::Stroke::new(1.0_f32, theme::LINE))
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(16, 10))
                    .show(ui, |ui| ui.add(egui::Label::new(dynamic(testo)).wrap()));
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, vec2};

    #[test]
    fn immagine_e_coordinate() {
        let spazio = Rect::from_min_size(pos2(0.0, 100.0), vec2(400.0, 600.0));
        let mut s = Vec2::ZERO;
        let r = riquadro(spazio, [1920, 1080], 1.0, &mut s);
        assert_eq!((r.width(), r.height(), r.center()), (400.0, 225.0, spazio.center()));
        assert_eq!(remote(r, r.left_top()), (0, 0));
        assert_eq!(remote(r, r.right_bottom() + vec2(50.0, 50.0)), (65535, 65535));
        // Ingrandita non lascia mai il bordo scoperto dove riempie lo schermo
        s = vec2(9999.0, 9999.0);
        let r = riquadro(spazio, [1920, 1080], 4.0, &mut s);
        assert_eq!((r.left(), r.top()), (0.0, 100.0));
        s = vec2(50.0, 50.0);
        riquadro(spazio, [1920, 1080], 1.0, &mut s);
        assert_eq!(s, Vec2::ZERO);
    }
}
