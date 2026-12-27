//! Interfaccia: stato generale e scelta della pagina.

mod chat;
mod home;
pub mod i18n;
mod session;
mod settings;
pub mod theme;
mod tray;
mod update;

use crate::config::Config;
use crate::host::Host;
use crate::viewer::{parse_id, Session};
use crate::{input, system};
use eframe::egui;
use i18n::{fill, t};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

const ICON: &[u8] = include_bytes!("../../assets/icon.png");

#[derive(PartialEq, Clone, Copy)]
pub enum Page {
    Home,
    Settings,
}

pub struct App {
    pub host: Arc<Host>,
    pub page: Page,
    target: String,
    password: String,
    /// password dell'ultima connessione, per salvarla se riesce
    last_password: String,
    relay_edit: String,
    fixed_edit: String,
    /// finestra del codice di invito aperta
    invite_open: bool,
    reply_edit: String,
    reply_message: Option<(String, bool)>,
    /// testo e true se è un errore
    message: Option<(String, bool)>,
    /// indirizzo in corso e risultato in arrivo
    connecting: Option<(String, Receiver<std::io::Result<Session>>)>,
    remote: Option<session::Remote>,
    renaming: Option<(String, String)>,
    focus_password: bool,
    /// salvare la password del PC a cui ci si collega
    save_password: bool,
    host_chat_open: bool,
    host_chat_draft: String,
    host_chat_seen: usize,
    autostart: bool,
    #[cfg(windows)]
    service_on: bool,
    #[cfg(windows)]
    service_job: Option<std::thread::JoinHandle<Result<(), String>>>,
    had_session: bool,
    logo: egui::TextureHandle,
    tray: Option<tray::Tray>,
    update: update::Updater,
    /// avvio nascosto: eframe mostra la finestra dopo il primo fotogramma, la si nasconde subito dopo
    hide_at_start: bool,
}

pub use crate::BACKGROUND_ARG;

pub fn window_options() -> eframe::NativeOptions {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("AstroDesk")
        .with_inner_size([980.0, 620.0])
        .with_min_inner_size([720.0, 520.0]);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(ICON) {
        viewport = viewport.with_icon(icon);
    }
    // Un solo fotogramma in coda verso lo schermo: con il valore predefinito (2) il video
    // remoto arriverebbe a video fino a 16 ms più tardi a 60 Hz
    let wgpu_options =
        eframe::egui_wgpu::WgpuConfiguration { desired_maximum_frame_latency: Some(1), ..Default::default() };
    eframe::NativeOptions { viewport, wgpu_options, ..Default::default() }
}

impl App {
    pub fn new(ctx: &egui::Context, config: Config) -> Self {
        theme::apply(ctx);
        i18n::set(&config.language);
        let icon = eframe::icon_data::from_png_bytes(ICON).unwrap_or_default();
        let size = [icon.width as usize, icon.height as usize];
        let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
        let logo = ctx.load_texture(
            "logo",
            image,
            egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear)),
        );
        let (relay_edit, fixed_edit) = (config.relay.clone(), config.fixed_password.clone());
        let wake = ctx.clone();
        Self {
            host: Host::new(config, downloads(), Box::new(move || wake.request_repaint())),
            page: Page::Home,
            target: String::new(),
            password: String::new(),
            last_password: String::new(),
            relay_edit,
            fixed_edit,
            invite_open: false,
            reply_edit: String::new(),
            reply_message: None,
            message: None,
            connecting: None,
            remote: None,
            renaming: None,
            focus_password: false,
            save_password: false,
            host_chat_open: false,
            host_chat_draft: String::new(),
            host_chat_seen: 0,
            autostart: refresh_autostart(),
            #[cfg(windows)]
            service_on: crate::service::is_installed(),
            #[cfg(windows)]
            service_job: None,
            had_session: false,
            logo,
            tray: None,
            update: update::Updater::start(ctx),
            hide_at_start: false,
        }
    }

    pub fn connect(&mut self, ctx: &egui::Context, target: &str, password: &str) {
        let (tx, rx) = channel();
        // L'ID si salva senza spazi, così non finisce due volte nei recenti
        let target = parse_id(target).unwrap_or_else(|| target.trim().to_string());
        let relay = self.host.config.lock().unwrap().relay.clone();
        self.message = None;
        self.last_password = password.to_string();
        self.connecting = Some((target.clone(), rx));
        let (ctx, password) = (ctx.clone(), password.to_string());
        std::thread::spawn(move || {
            let wake = ctx.clone();
            let wake = move || wake.request_repaint();
            let _ = tx.send(Session::connect(&target, &password, &relay, downloads(), wake));
            ctx.request_repaint();
        });
    }

    fn poll_connection(&mut self) {
        let Some((target, rx)) = &self.connecting else { return };
        let Ok(result) = rx.try_recv() else { return };
        let target = target.clone();
        self.connecting = None;
        match result {
            Ok(session) => {
                input::keyboard_sink(session.key_sender());
                self.password.clear();
                // un codice di invito vale una volta: non finisce nei recenti
                if crate::wan::is_invite(&target) {
                    self.target.clear();
                    self.last_password.clear();
                    let title = t("Codice di invito").into();
                    self.remote = Some(session::Remote::new(session, title, String::new()));
                    return;
                }
                let mut c = self.host.config.lock().unwrap();
                let saved = self.save_password.then_some(self.last_password.as_str());
                c.remember(&target, saved);
                self.last_password.clear();
                c.save();
                let name = c.recents[0].name.clone();
                let title = if name.is_empty() { target.clone() } else { name };
                self.remote = Some(session::Remote::new(session, title, target));
            }
            Err(e) => {
                // Chiave di accesso sempre attivo rifiutata: quel PC l'ha revocata
                let revoked = std::mem::take(&mut self.last_password)
                    .starts_with(astro_protocol::TRUST_PREFIX)
                    && e.to_string() == "Password errata";
                if revoked {
                    let mut c = self.host.config.lock().unwrap();
                    if let Some(r) = c.recents.iter_mut().find(|r| r.target == target) {
                        r.secret.clear();
                        r.trusted = false;
                    }
                    c.save();
                    let text = t("Questo PC ha revocato l'accesso sempre attivo: inserisci la password");
                    self.message = Some((text.into(), true));
                    self.focus_password = true;
                } else {
                    self.message = Some((e.to_string(), true));
                }
            }
        }
    }

    /// Salva nei recenti la chiave di accesso sempre attivo appena data dal PC remoto.
    fn save_trust(&mut self) {
        let Some(r) = self.remote.as_mut() else { return };
        let Some(token) = r.trust.take() else { return };
        if r.target.is_empty() {
            return;
        }
        let mut c = self.host.config.lock().unwrap();
        c.remember(&r.target, Some(&token));
        c.save();
    }

    /// L'accesso sempre attivo funziona solo se AstroDesk è acceso: parte con il sistema
    /// e chiudendo la finestra resta in background.
    fn keep_running(&mut self) {
        let mut c = self.host.config.lock().unwrap();
        if !c.keep_in_tray {
            c.keep_in_tray = true;
            c.save();
        }
        drop(c);
        if !self.autostart && system::set_autostart(true) {
            self.autostart = true;
        }
    }

    /// Richiesta di accesso: finestra in primo piano con Accetta / Rifiuta.
    fn approval_dialog(&mut self, ctx: &egui::Context) {
        let Some(who) = self.host.pending_approval() else { return };
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        egui::Modal::new("richiesta".into()).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(egui::RichText::new(t("Richiesta di accesso")).font(theme::semibold(19.0)));
            ui.add_space(4.0);
            ui.label(fill("Qualcuno ({}) vuole vedere e controllare questo PC.", &[&who]));
            ui.label(theme::muted(t("Accetta solo se conosci questa persona e te l'aspettavi.")).small());
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if theme::primary(ui, true, t("Accetta")).clicked() {
                    self.host.decide(true);
                }
                let always = ui.button(t("Accetta sempre")).on_hover_text(t(
                    "Questo dispositivo potrà ricollegarsi quando vuole senza conferma. AstroDesk partirà con il sistema e resterà attivo in background. Puoi revocarlo dalle impostazioni.",
                ));
                if always.clicked() {
                    self.host.allow_always();
                    self.keep_running();
                }
                if ui.button(t("Rifiuta")).clicked() {
                    self.host.decide(false);
                }
            });
        });
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }

    /// Avviso sempre visibile mentre qualcuno controlla questo PC.
    fn controlled_banner(&mut self, ctx: &egui::Context) {
        let Some((who, time)) = self.host.active_session() else { return };
        let who_for_trust = who.clone();
        let frame = egui::Frame::new().fill(theme::DANGER).inner_margin(egui::Margin::symmetric(20, 8));
        egui::TopBottomPanel::top("avviso").frame(frame).show_separator_line(false).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(t("Questo PC è controllato")).font(theme::semibold(15.0)));
                let name =
                    self.host.remote.lock().unwrap().as_ref().map(|h| h.name.clone()).unwrap_or_default();
                let from = if name.is_empty() { who } else { format!("{name} ({who})") };
                ui.label(fill("da {}, {}", &[&from, &theme::duration(time)]));
                let trusted = self.host.trusted_session.lock().unwrap().is_some();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t("Disconnetti")).clicked() {
                        self.host.kick();
                    }
                    if trusted {
                        ui.label(theme::muted(t("Accesso sempre attivo")).color(egui::Color32::WHITE));
                    } else if ui
                        .button(t("Consenti sempre"))
                        .on_hover_text(t("Potrà ricollegarsi quando vuole senza conferma"))
                        .clicked()
                    {
                        self.host.trust_session(&who_for_trust);
                        self.keep_running();
                    }
                    let total = self.host.chat.lock().unwrap().len();
                    if self.host_chat_open {
                        self.host_chat_seen = total;
                    }
                    let unread = total - self.host_chat_seen.min(total);
                    let label = if unread > 0 { fill("Chat ({})", &[&unread]) } else { t("Chat").into() };
                    if ui.button(label).clicked() {
                        self.host_chat_open = !self.host_chat_open;
                    }
                });
            });
        });
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }
}

impl App {
    /// Chat sul PC controllato: pannello a destra.
    fn host_chat(&mut self, ctx: &egui::Context) {
        if self.host.active_session().is_none() {
            self.host_chat_open = false;
            self.host_chat_seen = 0;
            return;
        }
        // Un messaggio nuovo apre il pannello da solo
        let total = self.host.chat.lock().unwrap().len();
        if total > self.host_chat_seen && !self.host_chat_open {
            self.host_chat_open = self.host.chat.lock().unwrap().last().is_some_and(|m| !m.0);
        }
        if !self.host_chat_open {
            return;
        }
        let messages = self.host.chat.lock().unwrap().clone();
        let frame = egui::Frame::new().fill(theme::SURFACE).inner_margin(12);
        egui::SidePanel::right("chat-host").default_width(280.0).max_width(420.0).frame(frame).show(
            ctx,
            |ui| {
                ui.label(egui::RichText::new(t("Chat")).font(theme::semibold(16.0)));
                if let Some(text) = chat::panel(ui, &messages, &mut self.host_chat_draft) {
                    self.host.send_chat(&text);
                }
            },
        );
    }
}

impl App {
    /// Crea l'icona al primo giro; chiudere la finestra la nasconde se l'opzione è attiva.
    fn tray_and_close(&mut self, ctx: &egui::Context) {
        let keep = self.host.config.lock().unwrap().keep_in_tray;
        if keep && self.tray.is_none() {
            self.tray = tray::create(ctx, ICON);
            if self.tray.is_some() {
                self.watch_host(ctx);
            }
        }
        if !keep {
            self.tray = None;
        }
        let closing = ctx.input(|i| i.viewport().close_requested());
        // Durante una sessione di controllo la chiusura chiude davvero
        if closing && self.remote.is_none() {
            if self.tray.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                tray::hide(ctx);
            } else if !self.host.config.lock().unwrap().trusted.is_empty() {
                // Senza icona (Linux): con dispositivi fidati si riduce a icona invece di chiudere
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
        }
    }

    /// Avvio con il sistema: la finestra resta nascosta, AstroDesk aspetta le connessioni.
    /// Senza icona nell'area di notifica la finestra si mostra ridotta a icona.
    pub fn start_hidden(&mut self, ctx: &egui::Context) {
        if self.host.config.lock().unwrap().keep_in_tray {
            self.tray = tray::create(ctx, ICON);
        }
        if self.tray.is_some() {
            self.watch_host(ctx);
            self.hide_at_start = true;
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
    }

    /// Con la finestra nascosta l'interfaccia non gira: un thread la riapre quando
    /// qualcuno chiede di entrare o prende il controllo.
    fn watch_host(&self, ctx: &egui::Context) {
        let (host, ctx) = (self.host.clone(), ctx.clone());
        std::thread::spawn(move || {
            let mut was = false;
            loop {
                let now = host.pending_approval().is_some() || host.active_session().is_some();
                if now && !was {
                    tray::show(&ctx);
                }
                was = now;
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        });
    }
}

/// Avvio automatico attivo? Quello delle versioni precedenti apriva la finestra: si riscrive
/// (in un thread) con l'avvio nascosto. Gli altri restano com'erano.
fn refresh_autostart() -> bool {
    let on = system::autostart();
    if on {
        std::thread::spawn(|| {
            if system::autostart_needs_update() {
                system::set_autostart(true);
            }
        });
    }
    on
}

pub fn downloads() -> std::path::PathBuf {
    crate::config::home_dir().join("Downloads").join("AstroDesk")
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        // Primo fotogramma: la finestra non c'è ancora. Dal secondo eframe l'ha mostrata: via subito
        if self.hide_at_start {
            if ctx.cumulative_pass_nr() == 0 {
                ctx.request_repaint();
            } else {
                self.hide_at_start = false;
                tray::hide(ctx);
            }
        }
        self.poll_connection();
        self.save_trust();
        self.host.fill_trusted_name();
        self.tray_and_close(ctx);
        // Quando qualcuno si collega la finestra torna visibile: niente controllo di nascosto
        let controlled = self.host.active_session().is_some();
        if controlled && !self.had_session {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        self.had_session = controlled;
        self.controlled_banner(ctx);
        self.approval_dialog(ctx);
        self.host_chat(ctx);
        self.update_banner(ctx);
        if self.remote.is_some() {
            self.session(ctx);
        } else if self.page == Page::Settings {
            self.settings(ctx);
        } else {
            self.home(ctx);
            self.invite_dialog(ctx);
        }
    }
}
