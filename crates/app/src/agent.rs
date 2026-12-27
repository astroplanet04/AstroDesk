//! Servizio di Windows, parte applicativa: l'agent (host senza finestra, come SYSTEM) e il
//! collegamento dell'interfaccia all'agent. Quando il servizio è attivo fa lui da host e la
//! finestra si limita a mostrarne lo stato e a passargli le impostazioni.

use crate::config::{Config, TrustedDevice};
use crate::host::{AgentCmd, Host};
use crate::service::{self, AgentSettings, IpcClient, IpcEvent, IpcRequest};
use astro_protocol::Hello;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// File in cui `--install-service` lascia l'errore: l'exe senza console non può stamparlo.
pub fn error_file() -> PathBuf {
    std::env::temp_dir().join("astrodesk-service-error.txt")
}

/// Corpo di `--install-service` / `--uninstall-service`: codice di uscita.
pub fn service_command(install: bool) -> i32 {
    let _ = std::fs::remove_file(error_file());
    let result = if install { service::install() } else { service::uninstall() };
    match result {
        Ok(()) => 0,
        Err(e) => {
            let _ = std::fs::write(error_file(), &e);
            eprintln!("{e}");
            1
        }
    }
}

/// Avvio con `--agent`: host completo senza interfaccia, guidato dalla named pipe.
pub fn run() -> Result<(), String> {
    service::agent_init()?;
    crate::capture::dpi_aware();
    // SYSTEM non ha una cartella Download dell'utente: si usa quella pubblica
    let public =
        std::env::var_os("PUBLIC").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Users\Public"));
    let host = Host::new(Config::load(), public.join("Downloads").join("AstroDesk"), Box::new(|| {}));
    host.start();
    let (events, rx) = mpsc::channel();
    let h = host.clone();
    service::ipc_server(move |request| handle(&h, request), rx);
    // Le richieste di accesso si annunciano subito (lo stato completo arriva con Status)
    let mut announced = 0;
    loop {
        thread::sleep(Duration::from_millis(250));
        if let Some((id, who)) = host.pending_request() {
            if id != announced {
                announced = id;
                let _ = events.send(IpcEvent::AskApproval { id, who });
            }
        }
    }
}

fn status(host: &Host) -> IpcEvent {
    let id = host.config.lock().unwrap().id.clone();
    let chat = host.chat.lock().unwrap();
    let chat = chat[chat.len().saturating_sub(200)..].to_vec();
    IpcEvent::Status {
        id,
        password: host.temp_password.lock().unwrap().clone(),
        relay: host.relay_status.lock().unwrap().clone(),
        controlled_by: host.active_session().map(|s| s.0),
        relay_ok: host.relay_ok.load(Ordering::SeqCst),
        approval: host.pending_request(),
        remote_name: host.remote.lock().unwrap().as_ref().map(|h| h.name.clone()).unwrap_or_default(),
        chat,
        wan: host.wan_status.lock().unwrap().clone(),
        wan_ok: host.wan_ok.load(Ordering::SeqCst),
        invite: host.invite.lock().unwrap().clone(),
    }
}

fn handle(host: &Arc<Host>, request: IpcRequest) -> Option<IpcEvent> {
    match request {
        IpcRequest::Status => Some(status(host)),
        IpcRequest::NewPassword => {
            host.new_temp_password();
            Some(status(host))
        }
        IpcRequest::Decide { allow, id } => {
            host.decide_request(id, allow);
            None
        }
        IpcRequest::Settings(s) => {
            let mut c = host.config.lock().unwrap();
            let relay_changed = c.relay != s.relay;
            c.relay = s.relay;
            // la password fissa vale solo se è abbastanza lunga, come nell'interfaccia
            c.fixed_password = s.fixed_password;
            c.allow_input = s.allow_input;
            c.allow_clipboard = s.allow_clipboard;
            c.allow_files = s.allow_files;
            c.ask_approval = s.ask_approval;
            c.direct = s.direct;
            c.direct_port = s.direct_port;
            c.p2p = s.p2p;
            // I fidati li decide l'utente; l'ultimo accesso visto qui si conserva
            let old = std::mem::take(&mut c.trusted);
            c.trusted = s
                .trusted
                .into_iter()
                .map(|(id, name, key)| {
                    let last = old.iter().find(|d| d.id == id).map_or(0, |d| d.last);
                    let added = old.iter().find(|d| d.id == id).map_or_else(crate::config::now, |d| d.added);
                    TrustedDevice { id, name, added, last, key, secret: String::new() }
                })
                .collect();
            c.save();
            drop(c);
            if relay_changed {
                host.reconnect_relay();
            }
            None
        }
        IpcRequest::Kick => {
            host.kick();
            None
        }
        IpcRequest::Chat { text } => {
            host.send_chat(&text);
            None
        }
        IpcRequest::InviteReply { code } => {
            let _ = host.invite_reply(&code);
            None
        }
        IpcRequest::Trust { token } => {
            host.deliver_trust(token, false);
            None
        }
    }
}

fn settings(c: &Config) -> AgentSettings {
    AgentSettings {
        relay: c.relay.clone(),
        fixed_password: c.fixed_password.clone(),
        allow_input: c.allow_input,
        allow_clipboard: c.allow_clipboard,
        allow_files: c.allow_files,
        ask_approval: c.ask_approval,
        direct: c.direct,
        direct_port: c.direct_port,
        p2p: c.p2p,
        trusted: c.trusted.iter().map(|d| (d.id.clone(), d.name.clone(), d.key.clone())).collect(),
    }
}

/// Lato interfaccia: se il servizio è attivo mette l'host locale in standby e ne mostra lo stato.
pub fn link(host: Arc<Host>, wake: impl Fn() + Send + 'static) {
    thread::spawn(move || {
        let mut client: Option<IpcClient> = None;
        let mut sent: Option<AgentSettings> = None;
        let mut checked = Instant::now() - Duration::from_secs(60);
        let (cmd_tx, cmd_rx) = mpsc::channel::<AgentCmd>();
        loop {
            if client.as_ref().is_none_or(|c| !c.connected()) {
                client = None;
                sent = None;
                if host.standby.swap(false, Ordering::SeqCst) {
                    // servizio sparito: torna a fare da host questa finestra
                    *host.mirror.lock().unwrap() = Default::default();
                    host.set_pending_request(None);
                    *host.remote.lock().unwrap() = None;
                    wake();
                }
                if checked.elapsed() >= Duration::from_secs(3) {
                    checked = Instant::now();
                    if service::is_running() {
                        client = IpcClient::connect();
                    }
                }
                let Some(_) = &client else {
                    thread::sleep(Duration::from_millis(500));
                    continue;
                };
                let tx = cmd_tx.clone();
                *host.forward.lock().unwrap() = Some(Box::new(move |cmd| {
                    let _ = tx.send(cmd);
                }));
                host.standby.store(true, Ordering::SeqCst);
                // chiude la registrazione al relay di questa finestra: ora è il servizio
                host.reconnect_relay();
                host.kick_local();
                *host.relay_status.lock().unwrap() = "Gestito dal servizio di AstroDesk".into();
                wake();
            }
            let Some(c) = &client else { continue };
            let now = settings(&host.config.lock().unwrap());
            if sent.as_ref() != Some(&now) && c.send(IpcRequest::Settings(now.clone())) {
                sent = Some(now);
            }
            while let Ok(cmd) = cmd_rx.try_recv() {
                let request = match cmd {
                    AgentCmd::Decide(id, allow) => IpcRequest::Decide { allow, id },
                    AgentCmd::Kick => IpcRequest::Kick,
                    AgentCmd::NewPassword => IpcRequest::NewPassword,
                    AgentCmd::Chat(text) => IpcRequest::Chat { text },
                    AgentCmd::Reply(code) => IpcRequest::InviteReply { code },
                    AgentCmd::Trust(token) => IpcRequest::Trust { token },
                };
                c.send(request);
            }
            c.send(IpcRequest::Status);
            thread::sleep(Duration::from_millis(400));
            let mut changed = false;
            while let Some(event) = c.try_recv() {
                changed |= apply(&host, event);
            }
            if changed {
                wake();
            }
        }
    });
}

/// Copia lo stato dell'agent nell'host locale. True se qualcosa è cambiato.
fn apply(host: &Host, event: IpcEvent) -> bool {
    match event {
        IpcEvent::AskApproval { id, who } => {
            host.set_pending_request(Some((id, who)));
            true
        }
        IpcEvent::Status {
            id,
            password,
            relay,
            controlled_by,
            relay_ok,
            approval,
            remote_name,
            chat,
            wan,
            wan_ok,
            invite,
        } => {
            host.wan_ok.store(wan_ok, Ordering::SeqCst);
            let wan_changed = std::mem::replace(&mut *host.wan_status.lock().unwrap(), wan.clone()) != wan
                || std::mem::replace(&mut *host.invite.lock().unwrap(), invite.clone()) != invite;
            let before = (
                host.temp_password.lock().unwrap().clone(),
                host.relay_status.lock().unwrap().clone(),
                host.pending_request(),
                host.active_session().map(|s| s.0),
                host.chat.lock().unwrap().len(),
            );
            *host.temp_password.lock().unwrap() = password;
            *host.relay_status.lock().unwrap() =
                if relay_ok { "Online tramite il servizio".into() } else { relay };
            host.relay_ok.store(relay_ok, Ordering::SeqCst);
            host.set_pending_request(approval);
            {
                let mut m = host.mirror.lock().unwrap();
                m.id = id;
                // la durata riparte solo se cambia chi controlla
                m.session = match (controlled_by, m.session.take()) {
                    (Some(who), Some((old, since))) if old == who => Some((who, since)),
                    (Some(who), _) => Some((who, Instant::now())),
                    (None, _) => None,
                };
                let remote = m.session.as_ref().map(|_| Hello { name: remote_name, ..Default::default() });
                *host.remote.lock().unwrap() = remote;
            }
            *host.chat.lock().unwrap() = chat;
            let after = (
                host.temp_password.lock().unwrap().clone(),
                host.relay_status.lock().unwrap().clone(),
                host.pending_request(),
                host.active_session().map(|s| s.0),
                host.chat.lock().unwrap().len(),
            );
            before != after || wan_changed
        }
    }
}
