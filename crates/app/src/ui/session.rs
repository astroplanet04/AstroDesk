//! Vista del PC remoto: schermo, barra dei comandi e file.

use super::i18n::{fill, t};
use super::theme::{self, icon, muted};
use super::App;
use crate::input::{self, keys};
use crate::viewer::{Event, Hotkey, Session};
use astro_protocol::{Entry, Hello, Hit, Monitor, Msg, GAME_CAPS, SEARCH_CAPS, SEARCH_LIMIT};
use eframe::egui::{self, Color32, RichText};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

type Keys = &'static [(u16, bool)];
/// Scorciatoie che Windows non lascia passare o scomode da premere (codici di scansione).
const SHORTCUTS: [(&str, Keys); 5] = [
    ("Gestione attività", &[(0x1D, false), (0x2A, false), (0x01, false)]),
    ("Mostra desktop", &[(0x5B, true), (0x20, false)]),
    ("Esegui", &[(0x5B, true), (0x13, false)]),
    ("Esplora file", &[(0x5B, true), (0x12, false)]),
    ("Chiudi finestra attiva", &[(0x38, false), (0x3E, false)]),
];

#[derive(Default)]
struct Files {
    open: bool,
    path: String,
    entries: Vec<Entry>,
    error: String,
    loading: bool,
    /// testo del campo di ricerca: filtra subito la cartella aperta
    filter: String,
    /// ricerca nelle sottocartelle, fatta dal PC remoto
    search: Option<Search>,
    last_search: u32,
}

struct Search {
    id: u32,
    /// cartella di partenza ("" = tutti i dischi) e testo cercato
    root: String,
    query: String,
    hits: Vec<Hit>,
    done: bool,
}

/// Cosa è stato cliccato in una riga del pannello dei file.
#[derive(PartialEq)]
enum RowClick {
    None,
    Open,
    DownloadFolder,
}

pub(super) struct Remote {
    session: Session,
    title: String,
    /// ID o indirizzo usato per collegarsi (vuoto con un codice di invito)
    pub target: String,
    /// chiave di accesso sempre attivo appena ricevuta, da salvare nei recenti
    pub trust: Option<String>,
    started: Instant,
    texture: Option<egui::TextureHandle>,
    monitors: Vec<Monitor>,
    monitor: usize,
    quality: u8,
    notice: Option<(String, Instant)>,
    can_input: bool,
    files: Files,
    last_mouse: (u16, u16),
    buttons: [bool; 3],
    focused: bool,
    /// tasti e modificatori premuti, quando la tastiera arriva dalla finestra
    held: std::collections::HashSet<(u16, bool)>,
    fullscreen: bool,
    bar_visible: bool,
    /// l'utente remoto non ha ancora accettato
    waiting: bool,
    remote: Option<Hello>,
    chat: Vec<(bool, String)>,
    chat_open: bool,
    chat_draft: String,
    unread: usize,
    /// modalità gioco scelta: il primo clic sull'immagine cattura il puntatore
    game: bool,
    /// puntatore catturato: il mouse manda movimenti relativi
    locked: bool,
    /// resto dei movimenti sotto il pixel
    rel: egui::Vec2,
    /// Ctrl+Alt+Maiusc+M quando i tasti arrivano dalla finestra (Linux, macOS)
    combo: Hotkey,
}

impl Remote {
    pub fn new(session: Session, title: String, target: String) -> Self {
        Self {
            session,
            title,
            target,
            trust: None,
            started: Instant::now(),
            texture: None,
            monitors: Vec::new(),
            monitor: 0,
            quality: 65,
            notice: None,
            can_input: true,
            files: Files::default(),
            last_mouse: (0, 0),
            buttons: [false; 3],
            focused: false,
            held: Default::default(),
            fullscreen: false,
            bar_visible: false,
            waiting: false,
            remote: None,
            chat: Vec::new(),
            chat_open: false,
            chat_draft: String::new(),
            unread: 0,
            game: false,
            locked: false,
            rel: egui::Vec2::ZERO,
            combo: Hotkey::default(),
        }
    }

    /// L'host capisce i movimenti relativi (AstroDesk 1.6 o successivo).
    fn supports_game(&self) -> bool {
        self.remote.as_ref().is_some_and(|h| h.codecs.iter().any(|c| c == GAME_CAPS))
    }

    /// Cattura o libera il puntatore. Su Windows e Linux resta chiuso nella finestra e nascosto
    /// (i movimenti arrivano comunque, grezzi); su macOS si blocca del tutto.
    fn set_locked(&mut self, ctx: &egui::Context, on: bool) {
        if self.locked == on {
            return;
        }
        self.locked = on;
        let grab = match (on, cfg!(target_os = "macos")) {
            (false, _) => egui::CursorGrab::None,
            (true, true) => egui::CursorGrab::Locked,
            (true, false) => egui::CursorGrab::Confined,
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(grab));
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(!on));
        self.rel = egui::Vec2::ZERO;
        if on {
            let text = t("Mouse catturato: Ctrl+Alt+Maiusc+M per liberarlo");
            self.notice = Some((text.into(), Instant::now()));
        } else {
            // Nessun tasto del mouse deve restare premuto sul PC remoto
            for (b, down) in self.buttons.iter_mut().enumerate() {
                if std::mem::take(down) {
                    self.session.send(Msg::Click { button: b as u8, down: false });
                }
            }
        }
    }

    fn browse(&mut self, path: String) {
        // In un'altra cartella la ricerca di prima non vale più
        if path != self.files.path {
            self.stop_search();
            self.files.filter.clear();
        }
        self.files.loading = true;
        self.files.error.clear();
        self.session.send(Msg::ListDir(path));
    }

    /// L'host sa cercare nelle sottocartelle (AstroDesk 1.6 o successivo).
    fn supports_search(&self) -> bool {
        self.remote.as_ref().is_some_and(|h| h.codecs.iter().any(|c| c == SEARCH_CAPS))
    }

    /// Cerca il testo del campo nella cartella aperta e in tutte le sue sottocartelle.
    fn start_search(&mut self) {
        let root = self.files.path.clone();
        self.search_in(root);
    }

    /// Cerca il testo del campo sotto `root` (vuoto = tutti i dischi).
    fn search_in(&mut self, root: String) {
        let query = self.files.filter.trim().to_string();
        if query.is_empty() {
            return;
        }
        self.files.last_search = self.files.last_search.wrapping_add(1).max(1);
        let id = self.files.last_search;
        self.session.send(Msg::Search { id, root: root.clone(), query: query.clone() });
        self.files.search = Some(Search { id, root, query, hits: Vec::new(), done: false });
    }

    /// Chiude i risultati; se la ricerca è ancora in corso il PC remoto la ferma.
    fn stop_search(&mut self) {
        if let Some(s) = self.files.search.take() {
            if !s.done {
                self.files.last_search = self.files.last_search.wrapping_add(1).max(1);
                let id = self.files.last_search;
                self.session.send(Msg::Search { id, root: String::new(), query: String::new() });
            }
        }
    }

    /// Applica quello che è arrivato dalla rete. Ritorna il motivo se la sessione è finita.
    fn receive(&mut self, ctx: &egui::Context) -> Option<String> {
        let mut closed = None;
        let events = std::mem::take(&mut *self.session.events.lock().unwrap());
        // Se ne sono arrivati più di uno insieme, i fotogrammi interi prima dell'ultimo sono già vecchi
        let last_full = events.iter().rposition(|e| matches!(e, Event::Frame(f) if f.is_full()));
        for (i, event) in events.into_iter().enumerate() {
            match event {
                Event::Frame(_) if last_full.is_some_and(|l| i < l) => {}
                Event::Frame(f) => {
                    let size = [f.width, f.height];
                    if self.texture.as_ref().is_none_or(|t| t.size() != size) {
                        let black = egui::ColorImage::new(size, Color32::BLACK);
                        self.texture = Some(ctx.load_texture("remoto", black, egui::TextureOptions::LINEAR));
                    }
                    if let Some(t) = self.texture.as_mut() {
                        for p in f.patches {
                            if p.image.size == size {
                                t.set(p.image, egui::TextureOptions::LINEAR);
                            } else {
                                t.set_partial([p.x, p.y], p.image, egui::TextureOptions::LINEAR);
                            }
                        }
                    }
                }
                Event::Monitors(list, current) => {
                    self.monitors = list;
                    self.monitor = current;
                }
                Event::Notice(t) => {
                    self.session.progress.lock().unwrap().clear();
                    self.notice = Some((t, Instant::now()));
                }
                Event::Permissions { input, files } => {
                    self.can_input = input;
                    self.files.open &= files;
                }
                Event::Dir(path, entries) => {
                    self.files.loading = false;
                    match entries {
                        Ok(list) => {
                            self.files.path = path;
                            self.files.entries = list;
                        }
                        Err(e) => self.files.error = e,
                    }
                }
                Event::Waiting => self.waiting = true,
                Event::Accepted => self.waiting = false,
                Event::Hello(h) => self.remote = Some(h),
                Event::Trusted(token) => {
                    let text = t("Accesso sempre attivo: potrai ricollegarti a questo PC senza conferma");
                    self.notice = Some((text.into(), Instant::now()));
                    self.trust = Some(token);
                }
                Event::Found(id, hits, done) => {
                    if let Some(s) = self.files.search.as_mut().filter(|s| s.id == id) {
                        let room = SEARCH_LIMIT.saturating_sub(s.hits.len());
                        s.hits.extend(hits.into_iter().take(room));
                        s.done |= done;
                    }
                }
                Event::Chat(t) => {
                    self.chat.push((false, t));
                    if !self.chat_open {
                        self.unread += 1;
                    }
                }
                Event::Closed(t) => closed = Some(t),
            }
        }
        closed
    }

    /// Barra dei comandi. True se si vuole chiudere la sessione.
    fn toolbar(&mut self, ui: &mut egui::Ui) -> bool {
        let mut close = false;
        ui.horizontal(|ui| {
            if ui.button(RichText::new(t("Disconnetti")).color(Color32::from_rgb(255, 128, 122))).clicked() {
                close = true;
            }
            ui.label(RichText::new(&self.title).font(theme::semibold(14.5))).on_hover_text(
                self.remote
                    .as_ref()
                    .map(|h| format!("{} ({}, AstroDesk {})", h.name, h.os, h.version))
                    .unwrap_or_default(),
            );
            ui.label(muted(theme::duration(self.started.elapsed())));
            if !self.can_input {
                ui.label(RichText::new(t("Solo visione")).color(theme::ACCENT));
            }
            ui.separator();

            if self.monitors.len() > 1 {
                ui.menu_button(fill("Schermo {}", &[&(self.monitor + 1)]), |ui| {
                    for (i, m) in self.monitors.iter().enumerate() {
                        let text = fill("Schermo {} ({} x {})", &[&(i + 1), &m.width, &m.height]);
                        if ui.selectable_label(self.monitor == i, text).clicked() {
                            self.session.send(Msg::SelectMonitor(i));
                            ui.close_menu();
                        }
                    }
                });
            }
            let levels = [(t("Veloce"), 40u8), (t("Bilanciata"), 65), (t("Nitida"), 88)];
            let current = levels.iter().find(|l| l.1 == self.quality).map_or("", |l| l.0);
            ui.menu_button(fill("Qualità: {}", &[&t(current).to_lowercase()]), |ui| {
                for (name, q) in levels {
                    if ui.selectable_label(self.quality == q, name).clicked() {
                        self.quality = q;
                        self.session.send(Msg::Quality(q));
                        ui.close_menu();
                    }
                }
            });
            ui.add_enabled_ui(self.can_input, |ui| {
                ui.menu_button(t("Comandi"), |ui| {
                    if ui
                        .button(t("Ctrl+Alt+Canc"))
                        .on_hover_text("Serve il servizio di AstroDesk sul PC remoto")
                        .clicked()
                    {
                        self.session.send(Msg::SecureAttention);
                        ui.close_menu();
                    }
                    ui.separator();
                    for (name, keys) in SHORTCUTS {
                        if ui.button(t(name)).clicked() {
                            let press = keys.iter().map(|k| (k, true));
                            for (&(scan, extended), down) in
                                press.chain(keys.iter().rev().map(|k| (k, false)))
                            {
                                self.session.send(Msg::Key { scan, extended, down });
                            }
                            ui.close_menu();
                        }
                    }
                });
            });
            if self.supports_game() && self.can_input {
                let hint = t("Cattura il puntatore e manda movimenti relativi, come vogliono i giochi in prima persona. Ctrl+Alt+Maiusc+M lo cattura o lo libera.");
                if ui.selectable_label(self.game, t("Mouse da gioco")).on_hover_text(hint).clicked() {
                    self.game = !self.game;
                    if !self.game {
                        self.set_locked(ui.ctx(), false);
                    }
                }
            }
            let chat = if self.unread > 0 { fill("Chat ({})", &[&self.unread]) } else { t("Chat").into() };
            if ui.selectable_label(self.chat_open, chat).clicked() {
                self.chat_open = !self.chat_open;
                self.unread = 0;
            }
            // audio solo se il PC remoto lo sa catturare
            if self.remote.as_ref().is_some_and(|h| h.audio) {
                let on = self.session.audio_on();
                if ui
                    .selectable_label(on, t("Audio"))
                    .on_hover_text(t("Ascolta l'audio del PC remoto"))
                    .clicked()
                {
                    self.session.set_audio(!on);
                }
            }
            if ui.selectable_label(self.files.open, t("File")).clicked() {
                self.files.open = !self.files.open;
                if self.files.open {
                    self.browse(self.files.path.clone());
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (symbol, hint) = if self.fullscreen {
                    (icon::WINDOW, t("Esci da schermo intero"))
                } else {
                    (icon::FULL, t("Schermo intero"))
                };
                if theme::icon_button(ui, symbol, hint).clicked() {
                    self.fullscreen = !self.fullscreen;
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
                }
                let s = *self.session.stats.lock().unwrap();
                let size = self.texture.as_ref().map(|t| format!("{}x{}   ", t.size()[0], t.size()[1]));
                // Schermo remoto fermo: l'host non manda fotogrammi, «0 fps» sembrerebbe un guasto
                let fps = if s.fps == 0 { t("schermo fermo").to_string() } else { format!("{} fps", s.fps) };
                let text = format!(
                    "{}   {:.1} Mbit/s   {}{} ms   {}",
                    fps,
                    s.kbit as f64 / 1000.0,
                    size.unwrap_or_default(),
                    s.ping_ms,
                    self.session.link
                );
                ui.add(egui::Label::new(muted(text).size(12.5)).truncate());
            });
        });
        close
    }

    fn files_panel(&mut self, ui: &mut egui::Ui) {
        let mut go: Option<String> = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new(t("File remoti")).font(theme::semibold(16.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::icon_button(ui, icon::CLOSE, t("Chiudi")).clicked() {
                    self.files.open = false;
                }
                if theme::icon_button(ui, icon::REFRESH, t("Aggiorna")).clicked() {
                    go = Some(self.files.path.clone());
                }
                if !self.files.path.is_empty()
                    && theme::icon_button(ui, icon::UP, t("Cartella superiore")).clicked()
                {
                    go = Some(parent(&self.files.path));
                }
            });
        });
        let place = if self.files.path.is_empty() { t("Dischi") } else { &self.files.path };
        ui.add(egui::Label::new(muted(place).size(12.5)).truncate());
        ui.add_space(6.0);
        self.search_box(ui);
        if !self.files.error.is_empty() {
            ui.add(
                egui::Label::new(
                    RichText::new(super::i18n::dynamic(&self.files.error))
                        .color(Color32::from_rgb(255, 128, 122)),
                )
                .wrap(),
            );
        }
        if self.files.loading {
            ui.spinner();
        }
        ui.separator();
        if self.files.search.is_some() {
            if let Some(path) = self.search_results(ui) {
                go = Some(path);
            }
        } else {
            self.folder_list(ui, &mut go);
        }
        if let Some(path) = go {
            self.browse(path);
        }
    }

    /// Campo di ricerca: scrivendo filtra la cartella aperta; Invio (o la lente) cerca anche
    /// nelle sottocartelle, sul PC remoto.
    fn search_box(&mut self, ui: &mut egui::Ui) {
        let deep = self.supports_search();
        let mut start = false;
        // Da destra: prima la lente, poi il campo prende esattamente lo spazio che resta
        // (un pixel in più farebbe crescere il pannello a ogni fotogramma)
        let row = egui::vec2(ui.available_width(), 38.0);
        ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut button = false;
            if deep {
                button = theme::icon_button(ui, icon::SEARCH, t("Cerca anche nelle sottocartelle")).clicked();
            }
            let hint = if self.files.path.is_empty() {
                t("Cerca nei dischi")
            } else {
                t("Cerca in questa cartella")
            };
            let field = theme::field(ui, &mut self.files.filter, hint, false, f32::INFINITY);
            // Cambiare il testo chiude i risultati di prima: si torna al filtro immediato
            if field.changed() && self.files.search.is_some() {
                self.stop_search();
            }
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if deep && enter {
                field.request_focus();
            }
            start = deep && (button || enter);
        });
        if start && !self.files.filter.trim().is_empty() {
            self.start_search();
        }
        let typing = !self.files.filter.trim().is_empty() && self.files.search.is_none();
        let tip = match (typing, deep) {
            (true, true) => t("Invio: cerca anche in tutte le sottocartelle. * e ? come in Esplora file."),
            (false, _) => t("Clicca un file per scaricarlo, trascinane uno sulla finestra per inviarlo."),
            (true, false) => t("Il PC remoto ha una versione che cerca solo nella cartella aperta."),
        };
        ui.label(muted(tip).small());
    }

    /// Contenuto della cartella, filtrato dal testo del campo di ricerca.
    fn folder_list(&mut self, ui: &mut egui::Ui, go: &mut Option<String>) {
        let terms: Vec<String> =
            crate::transfer::fold(&self.files.filter).split_whitespace().map(String::from).collect();
        let visible: Vec<usize> = (0..self.files.entries.len())
            .filter(|&i| {
                terms.is_empty()
                    || crate::transfer::name_matches(
                        &crate::transfer::fold(&self.files.entries[i].name),
                        &terms,
                    )
            })
            .collect();
        if visible.is_empty() && !terms.is_empty() && !self.files.loading {
            ui.label(muted(t("Nessun elemento con questo nome in questa cartella.")));
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, 34.0, visible.len(), |ui, rows| {
            for &i in &visible[rows] {
                let e = &self.files.entries[i];
                let path = join(&self.files.path, &e.name);
                match file_row(ui, &e.name, None, e.dir, e.size) {
                    RowClick::Open if e.dir => *go = Some(path),
                    RowClick::Open => self.session.send(Msg::GetFile(path)),
                    RowClick::DownloadFolder => self.session.send(Msg::GetFolder(path)),
                    RowClick::None => {}
                }
            }
        });
    }

    /// Risultati della ricerca nelle sottocartelle. Ritorna la cartella da aprire, se cliccata.
    fn search_results(&mut self, ui: &mut egui::Ui) -> Option<String> {
        let mut open = None;
        let (mut close, mut everywhere) = (false, false);
        let s = self.files.search.as_ref()?;
        let count = s.hits.len();
        ui.horizontal(|ui| {
            if !s.done {
                ui.spinner();
            }
            let status = match (s.done, count) {
                (false, n) => fill("Ricerca in corso: {}", &[&n]),
                (true, 0) => t("Nessun risultato").to_string(),
                (true, n) if n >= SEARCH_LIMIT => fill("Primi {} risultati", &[&n]),
                (true, 1) => t("1 risultato").to_string(),
                (true, n) => fill("{} risultati", &[&n]),
            };
            ui.label(RichText::new(status).font(theme::semibold(13.5)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let hint = if s.done { t("Chiudi i risultati") } else { t("Ferma la ricerca") };
                close = theme::icon_button(ui, icon::CLOSE, hint).clicked();
            });
        });
        let place = if s.root.is_empty() { t("tutti i dischi") } else { s.root.as_str() };
        ui.add(egui::Label::new(muted(fill("«{}» in {}", &[&s.query, &place])).size(12.0)).truncate());
        // Finita in una cartella: allarga a tutto il PC con un clic
        if s.done && !s.root.is_empty() {
            everywhere = ui.link(t("Cerca in tutti i dischi")).clicked();
        }
        ui.add_space(4.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, 44.0, count, |ui, rows| {
            for hit in &s.hits[rows] {
                let name =
                    hit.path.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or(&hit.path);
                let folder = parent(&hit.path);
                match file_row(ui, name, Some(&folder), hit.dir, hit.size) {
                    RowClick::Open if hit.dir => open = Some(hit.path.clone()),
                    RowClick::Open => self.session.send(Msg::GetFile(hit.path.clone())),
                    RowClick::DownloadFolder => self.session.send(Msg::GetFolder(hit.path.clone())),
                    RowClick::None => {}
                }
            }
        });
        if close || open.is_some() {
            self.stop_search();
        } else if everywhere {
            self.files.filter = s.query.clone();
            self.search_in(String::new());
        }
        open
    }

    fn screen(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if self.waiting {
            ui.centered_and_justified(|ui| {
                ui.label(muted(t("In attesa che l'utente del PC remoto accetti la connessione…")));
            });
            return;
        }
        let Some(t) = &self.texture else {
            ui.centered_and_justified(|ui| ui.spinner());
            return;
        };
        let [w, h] = t.size();
        let avail = ui.available_rect_before_wrap();
        // Scala mantenendo le proporzioni (in pixel fisici al massimo 1:1)
        let scale =
            (avail.width() / w as f32).min(avail.height() / h as f32).min(1.0 / ctx.pixels_per_point());
        let rect = egui::Rect::from_center_size(avail.center(), egui::vec2(w as f32, h as f32) * scale);
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter().image(t.id(), rect, uv, Color32::WHITE);
        let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        if !self.can_input || !self.supports_game() {
            self.game = false;
            self.set_locked(&ctx, false);
        }
        if self.can_input {
            // Si vede il cursore disegnato dal PC remoto. Gli host prima della 1.6 non lo disegnano
            // quando Windows lo nasconde (PC senza mouse, touch): con loro resta quello locale
            if response.hovered() && self.supports_game() {
                ctx.set_cursor_icon(egui::CursorIcon::None);
            }
            if self.locked {
                self.forward_relative(&ctx, rect);
            } else if self.game && response.hovered() && ctx.input(|i| i.pointer.primary_pressed()) {
                // Questo clic serve solo a catturare il puntatore: non arriva al gioco
                self.set_locked(&ctx, true);
            } else {
                self.forward_mouse(&ctx, rect, response.hovered());
            }
            if input::KEYS_FROM_WINDOW && ctx.input(|i| i.focused) {
                self.forward_keys(&ctx);
            }
        }
    }

    /// Traduce gli eventi del mouse sopra l'immagine in coordinate remote.
    fn forward_mouse(&mut self, ctx: &egui::Context, rect: egui::Rect, hovered: bool) {
        let to_remote = |p: egui::Pos2| {
            let x = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            let y = ((p.y - rect.top()) / rect.height()).clamp(0.0, 1.0);
            ((x * 65535.0) as u16, (y * 65535.0) as u16)
        };
        for event in ctx.input(|i| i.events.clone()) {
            match event {
                egui::Event::PointerMoved(p) => {
                    let pos = to_remote(p);
                    if (hovered || self.buttons.contains(&true)) && pos != self.last_mouse {
                        self.last_mouse = pos;
                        self.session.send(Msg::MouseMove { x: pos.0, y: pos.1 });
                    }
                }
                egui::Event::PointerButton { pos, button, pressed, .. } => {
                    let b = match button {
                        egui::PointerButton::Primary => 0,
                        egui::PointerButton::Secondary => 1,
                        egui::PointerButton::Middle => 2,
                        _ => continue,
                    };
                    // Pressione solo sopra l'immagine; il rilascio vale ovunque
                    if (pressed && hovered && rect.contains(pos)) || (!pressed && self.buttons[b]) {
                        self.buttons[b] = pressed;
                        let (x, y) = to_remote(pos);
                        self.session.send(Msg::MouseButton { button: b as u8, down: pressed, x, y });
                    }
                }
                egui::Event::MouseWheel { unit, delta, .. } if hovered => {
                    let k = match unit {
                        egui::MouseWheelUnit::Line => 120.0,
                        egui::MouseWheelUnit::Page => 360.0,
                        egui::MouseWheelUnit::Point => 2.4,
                    };
                    self.session.send(Msg::Wheel { dx: (-delta.x * k) as i32, dy: (delta.y * k) as i32 });
                }
                _ => {}
            }
        }
    }

    /// Puntatore catturato: movimenti grezzi del mouse (senza accelerazione) e tasti senza posizione.
    fn forward_relative(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        for event in ctx.input(|i| i.events.clone()) {
            match event {
                egui::Event::MouseMoved(delta) => self.rel += delta,
                egui::Event::PointerButton { button, pressed, .. } => {
                    let b = match button {
                        egui::PointerButton::Primary => 0,
                        egui::PointerButton::Secondary => 1,
                        egui::PointerButton::Middle => 2,
                        _ => continue,
                    };
                    if self.buttons[b] != pressed {
                        self.buttons[b] = pressed;
                        self.session.send(Msg::Click { button: b as u8, down: pressed });
                    }
                }
                egui::Event::MouseWheel { unit, delta, .. } => {
                    let k = match unit {
                        egui::MouseWheelUnit::Line => 120.0,
                        egui::MouseWheelUnit::Page => 360.0,
                        egui::MouseWheelUnit::Point => 2.4,
                    };
                    self.session.send(Msg::Wheel { dx: (-delta.x * k) as i32, dy: (delta.y * k) as i32 });
                }
                _ => {}
            }
        }
        let (dx, dy) = (self.rel.x.trunc(), self.rel.y.trunc());
        if dx != 0.0 || dy != 0.0 {
            self.rel -= egui::vec2(dx, dy);
            let clamp = |v: f32| v.clamp(i16::MIN as f32, i16::MAX as f32) as i16;
            self.session.send(Msg::MouseRelative { dx: clamp(dx), dy: clamp(dy) });
        }
        // Il puntatore nascosto resta sopra l'immagine: un clic non deve finire sulla barra
        if ctx.pointer_latest_pos().is_some_and(|p| !rect.shrink(40.0).contains(p)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorPosition(rect.center()));
        }
    }

    /// Linux e macOS: i tasti arrivano come eventi della finestra.
    fn forward_keys(&mut self, ctx: &egui::Context) {
        let (events, mods) = ctx.input(|i| (i.events.clone(), i.modifiers));
        let mut list: Vec<(keys::Scan, bool)> = keys::modifiers(mods).into_iter().collect();
        for event in events {
            if let egui::Event::Key { key, physical_key, pressed, .. } = event {
                if let Some(scan) = keys::from_egui(physical_key.unwrap_or(key)) {
                    list.push((scan, pressed));
                }
            }
        }
        for (scan, down) in list {
            // Niente pressioni doppie né rilasci di tasti mai premuti
            if !((down && self.held.insert(scan)) || (!down && self.held.remove(&scan))) {
                continue;
            }
            let mut hit = false;
            if self.combo.feed(scan.0, down, &mut hit) {
                if hit {
                    self.session.hotkey.store(true, Ordering::SeqCst);
                }
                continue;
            }
            self.session.send(Msg::Key { scan: scan.0, extended: scan.1, down });
        }
    }

    /// A schermo intero la barra scende portando il mouse in alto al centro.
    fn floating_bar(&mut self, ctx: &egui::Context) -> bool {
        let screen = ctx.screen_rect();
        if let Some(p) = ctx.pointer_latest_pos() {
            let middle = (p.x - screen.center().x).abs() < screen.width() * 0.25;
            if p.y <= 2.0 && middle && !self.buttons.contains(&true) {
                self.bar_visible = true;
            } else if p.y > 64.0 && !ctx.memory(|m| m.any_popup_open()) && !ctx.is_context_menu_open() {
                self.bar_visible = false;
            }
        }
        if !self.bar_visible {
            return false;
        }
        egui::Area::new("barra-intera".into())
            .order(egui::Order::Foreground)
            .fixed_pos(screen.left_top())
            .show(ctx, |ui| {
                bar_frame().show(ui, |ui| {
                    ui.set_width(screen.width() - 24.0);
                    self.toolbar(ui)
                })
            })
            .inner
            .inner
    }

    /// Messaggio in basso: trasferimenti e avvisi (questi spariscono da soli).
    fn toast(&mut self, ctx: &egui::Context) {
        if self.notice.as_ref().is_some_and(|n| n.1.elapsed() > Duration::from_secs(6)) {
            self.notice = None;
        }
        let progress = self.session.progress.lock().unwrap().clone();
        let dropping = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let text = match &self.notice {
            _ if dropping => t("Rilascia per inviare al PC remoto").to_string(),
            Some((text, _)) => super::i18n::dynamic(text),
            None if !progress.is_empty() => super::i18n::dynamic(&progress),
            None => return,
        };
        egui::Area::new("messaggio".into())
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -24.0])
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::RAISED)
                    .stroke(egui::Stroke::new(1.0_f32, theme::LINE))
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(16, 10))
                    .show(ui, |ui| ui.label(text));
            });
    }
}

fn bar_frame() -> egui::Frame {
    egui::Frame::new().fill(theme::SURFACE).inner_margin(egui::Margin::symmetric(12, 7))
}

/// I percorsi sono del PC remoto: si usa il suo separatore, non quello locale.
/// Riga del pannello dei file: icona, nome (con la cartella sotto, nei risultati di ricerca),
/// dimensione o pulsante per scaricare la cartella.
fn file_row(ui: &mut egui::Ui, name: &str, place: Option<&str>, dir: bool, size: u64) -> RowClick {
    let height = if place.is_some() { 44.0 } else { 34.0 };
    let (rect, row) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::click());
    let hovered = row.hovered() || ui.rect_contains_pointer(rect);
    if hovered {
        ui.painter().rect_filled(rect, 6.0, theme::RAISED);
    }
    let mut click = RowClick::None;
    let mut line = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(egui::vec2(8.0, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let (symbol, color) = match (dir, hovered) {
        (true, _) => (icon::FOLDER, theme::ACCENT),
        (false, true) => (icon::DOWNLOAD, theme::TEXT),
        (false, false) => (icon::FILE, theme::MUTED),
    };
    line.label(RichText::new(symbol).font(theme::icons(14.0)).color(color));
    line.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if !dir {
            ui.label(muted(theme::size(size)).size(12.0));
        } else if hovered {
            let get = egui::Button::new(RichText::new(icon::DOWNLOAD).font(theme::icons(13.0))).frame(false);
            if ui.add(get).on_hover_text(t("Scarica la cartella")).clicked() {
                click = RowClick::DownloadFolder;
            }
        }
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| match place {
            Some(place) => {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.add(egui::Label::new(name).truncate());
                    ui.add(egui::Label::new(muted(place).size(11.5)).truncate());
                });
            }
            None => {
                ui.add(egui::Label::new(name).truncate());
            }
        });
    });
    if click == RowClick::None && row.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        click = RowClick::Open;
    }
    click
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() || dir.ends_with(['\\', '/']) {
        format!("{dir}{name}")
    } else if dir.starts_with('/') {
        format!("{dir}/{name}")
    } else {
        format!("{dir}\\{name}")
    }
}

/// "C:\a\b" -> "C:\a" -> "C:\" -> "" (elenco dei dischi); "/a/b" -> "/a" -> "/" -> ""
fn parent(path: &str) -> String {
    let trimmed = path.trim_end_matches(['\\', '/']);
    match trimmed.rfind(['\\', '/']) {
        // "C:" oppure "" restano con il separatore: "C:\", "/"
        Some(i) if !trimmed[..i].is_empty() && !trimmed[..i].ends_with(':') => trimmed[..i].to_string(),
        Some(i) if trimmed.len() > i + 1 => path[..=i].to_string(),
        _ => String::new(),
    }
}

impl App {
    /// Apre il pannello dei file remoti (usato anche per le schermate del README).
    pub fn show_files(&mut self) {
        if let Some(r) = self.remote.as_mut() {
            r.files.open = true;
            r.browse(r.files.path.clone());
        }
    }

    /// Cerca nelle sottocartelle remote (usato per le schermate del README).
    /// Apre la chat della sessione (per le immagini della documentazione).
    pub fn show_chat(&mut self) {
        if let Some(r) = self.remote.as_mut() {
            r.chat_open = true;
            r.chat.push((false, "Ciao, vedi il mio schermo?".into()));
        }
    }

    pub fn search_files(&mut self, query: &str) {
        if let Some(r) = self.remote.as_mut() {
            r.files.filter = query.to_string();
            r.start_search();
        }
    }

    pub(super) fn session(&mut self, ctx: &egui::Context) {
        let Some(r) = self.remote.as_mut() else { return };
        let mut end = r.receive(ctx).map(|t| (t, true));

        for file in ctx.input(|i| i.raw.dropped_files.clone()) {
            if let Some(path) = file.path {
                r.notice = None;
                r.session.send_file(path);
            }
        }

        let close = if r.fullscreen {
            r.floating_bar(ctx)
        } else {
            egui::TopBottomPanel::top("barra").frame(bar_frame()).show(ctx, |ui| r.toolbar(ui)).inner
        };
        if close {
            end = Some((t("Sessione terminata").into(), false));
        }
        if r.chat_open {
            let frame = egui::Frame::new().fill(theme::SURFACE).inner_margin(12);
            egui::SidePanel::right("chat").default_width(280.0).max_width(420.0).frame(frame).show(
                ctx,
                |ui| {
                    ui.label(RichText::new(t("Chat")).font(theme::semibold(16.0)));
                    if let Some(text) = super::chat::panel(ui, &r.chat, &mut r.chat_draft) {
                        r.session.send(Msg::Chat(text.clone()));
                        r.chat.push((true, text));
                    }
                },
            );
        }
        if r.files.open {
            let frame = egui::Frame::new().fill(theme::SURFACE).inner_margin(16);
            egui::SidePanel::right("file")
                .default_width(320.0)
                .max_width(560.0)
                .frame(frame)
                .show(ctx, |ui| r.files_panel(ui));
        }
        let black = egui::Frame::new().fill(Color32::BLACK);
        egui::CentralPanel::default().frame(black).show(ctx, |ui| r.screen(ui));
        r.toast(ctx);

        // Ctrl+Alt+Maiusc+M: cattura o libera il mouse, e accende la modalità gioco se serve
        if r.session.hotkey.swap(false, Ordering::SeqCst) && r.supports_game() && r.can_input {
            let lock = !r.locked;
            r.game |= lock;
            r.set_locked(ctx, lock);
        }
        // Tastiera: attiva solo con la finestra in primo piano
        let focused = ctx.input(|i| i.focused);
        input::CAPTURE.store(focused && r.can_input && r.texture.is_some(), Ordering::Relaxed);
        if r.focused && !focused {
            r.set_locked(ctx, false);
            r.session.send(Msg::ReleaseAll);
            r.buttons = [false; 3];
            r.held.clear();
        }
        r.focused = focused;
        // Aggiorna tempo, statistiche e trasferimenti anche con lo schermo remoto fermo
        ctx.request_repaint_after(Duration::from_millis(250));

        if let Some(reason) = end {
            input::CAPTURE.store(false, Ordering::Relaxed);
            r.set_locked(ctx, false);
            if r.fullscreen {
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
            self.remote = None;
            self.message = Some(reason);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percorsi_remoti() {
        assert_eq!(join("", "C:\\"), "C:\\");
        assert_eq!(join("C:\\", "a"), "C:\\a");
        assert_eq!(join("C:\\a", "b"), "C:\\a\\b");
        assert_eq!(parent("C:\\a\\b"), "C:\\a");
        assert_eq!(parent("C:\\a"), "C:\\");
        assert_eq!(parent("C:\\"), "");
        assert_eq!(join("/home", "a"), "/home/a");
        assert_eq!(join("/", "a"), "/a");
        assert_eq!(parent("/home/a"), "/home");
        assert_eq!(parent("/home"), "/");
        assert_eq!(parent("/"), "");
    }
}
