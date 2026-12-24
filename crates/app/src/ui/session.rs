//! Vista del PC remoto: schermo, barra dei comandi e file.

use super::i18n::{fill, t};
use super::theme::{self, icon, muted};
use super::App;
use crate::input::{self, keys};
use crate::viewer::{Event, Session};
use astro_protocol::{Entry, Hello, Monitor, Msg};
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
}

pub(super) struct Remote {
    session: Session,
    title: String,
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
}

impl Remote {
    pub fn new(session: Session, title: String) -> Self {
        Self {
            session,
            title,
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
        }
    }

    fn browse(&mut self, path: String) {
        self.files.loading = true;
        self.files.error.clear();
        self.session.send(Msg::ListDir(path));
    }

    /// Applica quello che è arrivato dalla rete. Ritorna il motivo se la sessione è finita.
    fn receive(&mut self, ctx: &egui::Context) -> Option<String> {
        let mut closed = None;
        let events = std::mem::take(&mut *self.session.events.lock().unwrap());
        for event in events {
            match event {
                Event::Frame(f) => {
                    let size = [f.width, f.height];
                    if self.texture.as_ref().is_none_or(|t| t.size() != size) {
                        let black = egui::ColorImage::new(size, Color32::BLACK);
                        self.texture = Some(ctx.load_texture("remoto", black, egui::TextureOptions::LINEAR));
                    }
                    if let Some(t) = self.texture.as_mut() {
                        for p in f.patches {
                            let img = egui::ColorImage::from_rgb([p.w, p.h], &p.rgb);
                            t.set_partial([p.x, p.y], img, egui::TextureOptions::LINEAR);
                        }
                    }
                    self.session.send(Msg::FrameAck);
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
                let text = format!(
                    "{} fps   {:.1} Mbit/s   {} ms   {}",
                    s.fps,
                    s.kbit as f64 / 1000.0,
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
        ui.label(
            muted(t("Clicca un file per scaricarlo, trascinane uno sulla finestra per inviarlo.")).small(),
        );
        ui.separator();
        ui.spacing_mut().item_spacing.y = 0.0;
        let count = self.files.entries.len();
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, 34.0, count, |ui, rows| {
            for e in &self.files.entries[rows] {
                let (rect, row) =
                    ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), egui::Sense::click());
                if row.hovered() {
                    ui.painter().rect_filled(rect, 6.0, theme::RAISED);
                }
                let mut line = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect.shrink2(egui::vec2(8.0, 0.0)))
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                let (symbol, color) = match (e.dir, row.hovered()) {
                    (true, _) => (icon::FOLDER, theme::ACCENT),
                    (false, true) => (icon::DOWNLOAD, theme::TEXT),
                    (false, false) => (icon::FILE, theme::MUTED),
                };
                line.label(RichText::new(symbol).font(theme::icons(14.0)).color(color));
                line.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !e.dir {
                        ui.label(muted(theme::size(e.size)).size(12.0));
                    } else if row.hovered() || ui.rect_contains_pointer(rect) {
                        let get = egui::Button::new(RichText::new(icon::DOWNLOAD).font(theme::icons(13.0)))
                            .frame(false);
                        if ui.add(get).on_hover_text("Scarica la cartella").clicked() {
                            self.session.send(Msg::GetFolder(join(&self.files.path, &e.name)));
                        }
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(&e.name).truncate());
                    });
                });
                if row.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    let path = join(&self.files.path, &e.name);
                    if e.dir {
                        go = Some(path);
                    } else {
                        self.session.send(Msg::GetFile(path));
                    }
                }
            }
        });
        if let Some(path) = go {
            self.browse(path);
        }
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
        if self.can_input {
            if response.hovered() {
                ctx.set_cursor_icon(egui::CursorIcon::None); // si vede il cursore remoto
            }
            self.forward_mouse(&ctx, rect, response.hovered());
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

    /// Linux e macOS: i tasti arrivano come eventi della finestra.
    fn forward_keys(&mut self, ctx: &egui::Context) {
        let (events, mods) = ctx.input(|i| (i.events.clone(), i.modifiers));
        let send = |held: &mut std::collections::HashSet<(u16, bool)>, scan: keys::Scan, down: bool| {
            // Niente pressioni doppie né rilasci di tasti mai premuti
            if (down && held.insert(scan)) || (!down && held.remove(&scan)) {
                self.session.send(Msg::Key { scan: scan.0, extended: scan.1, down });
            }
        };
        for (scan, down) in keys::modifiers(mods) {
            send(&mut self.held, scan, down);
        }
        for event in events {
            if let egui::Event::Key { key, physical_key, pressed, .. } = event {
                if let Some(scan) = keys::from_egui(physical_key.unwrap_or(key)) {
                    send(&mut self.held, scan, pressed);
                }
            }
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
            egui::SidePanel::right("chat").default_width(280.0).frame(frame).show(ctx, |ui| {
                ui.label(RichText::new(t("Chat")).font(theme::semibold(16.0)));
                if let Some(text) = super::chat::panel(ui, &r.chat, &mut r.chat_draft) {
                    r.session.send(Msg::Chat(text.clone()));
                    r.chat.push((true, text));
                }
            });
        }
        if r.files.open {
            let frame = egui::Frame::new().fill(theme::SURFACE).inner_margin(16);
            egui::SidePanel::right("file")
                .default_width(320.0)
                .frame(frame)
                .show(ctx, |ui| r.files_panel(ui));
        }
        let black = egui::Frame::new().fill(Color32::BLACK);
        egui::CentralPanel::default().frame(black).show(ctx, |ui| r.screen(ui));
        r.toast(ctx);

        // Tastiera: attiva solo con la finestra in primo piano
        let focused = ctx.input(|i| i.focused);
        input::CAPTURE.store(focused && r.can_input && r.texture.is_some(), Ordering::Relaxed);
        if r.focused && !focused {
            r.session.send(Msg::ReleaseAll);
            r.buttons = [false; 3];
            r.held.clear();
        }
        r.focused = focused;
        // Aggiorna tempo, statistiche e trasferimenti anche con lo schermo remoto fermo
        ctx.request_repaint_after(Duration::from_millis(250));

        if let Some(reason) = end {
            input::CAPTURE.store(false, Ordering::Relaxed);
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
