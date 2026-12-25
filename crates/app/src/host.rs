//! Lato controllato: presenza sulla rete P2P (DHT), relay facoltativo, ascolto diretto e sessione.

use crate::capture::{self, Grabber};
use crate::config::{new_id, new_password, Config};
use crate::input::Injector;
pub use crate::net::{dial, my_hello, with_port};
use crate::transfer::{list_dir, send_file, send_folder, Receiver};
use crate::video::Encoder;
use crate::{p2p, wan};
use astro_protocol::*;
use std::io;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MAX_FAILURES: u32 = 5;
const LOCKOUT: Duration = Duration::from_secs(60);
const FRAME_TIME: Duration = Duration::from_millis(33);
const MAX_IN_FLIGHT: u32 = 2;

pub struct Host {
    pub config: Mutex<Config>,
    pub temp_password: Mutex<String>,
    pub relay_status: Mutex<String>,
    pub direct_status: Mutex<String>,
    pub relay_ok: AtomicBool,
    pub direct_ok: AtomicBool,
    /// raggiungibilità con l'ID senza relay (DHT, rete locale, codici di invito)
    pub wan_status: Mutex<String>,
    pub wan_ok: AtomicBool,
    /// codice di invito attuale (vuoto finché non si conosce nessun indirizzo)
    pub invite: Mutex<String>,
    beacon: Mutex<Option<wan::Beacon>>,
    /// Sessione attiva: descrizione e socket per poterla chiudere
    session: Mutex<Option<ActiveSession>>,
    failures: Mutex<(u32, Instant)>,
    handshakes: AtomicUsize,
    relay_control: Mutex<Option<TcpStream>>,
    pub download_dir: PathBuf,
    /// chi aspetta il permesso di entrare (provenienza)
    approval: Mutex<Option<(u64, String)>>,
    approvals: AtomicU64,
    /// true quando il servizio di Windows fa da host al posto di questa finestra
    pub standby: AtomicBool,
    /// stato dell'host del servizio, mostrato dall'interfaccia in standby
    pub mirror: Mutex<Mirror>,
    /// comandi per l'host del servizio (decisione, disconnessione, nuova password, chat)
    pub forward: Mutex<Option<Forward>>,
    decision: (Mutex<Option<bool>>, Condvar),
    /// messaggi della chat della sessione: (scritto da me, testo)
    pub chat: Mutex<Vec<(bool, String)>>,
    /// nome e sistema del PC che controlla
    pub remote: Mutex<Option<Hello>>,
    current: Mutex<Option<Arc<Shared>>>,
    /// Richiama l'interfaccia quando cambia qualcosa
    pub on_change: Box<dyn Fn() + Send + Sync>,
}

/// Provenienza, canale (per chiuderlo) e inizio della sessione.
type ActiveSession = (String, Box<dyn Stream>, Instant);
/// Inoltro dei comandi all'host del servizio.
type Forward = Box<dyn Fn(AgentCmd) + Send + Sync>;

/// Stato dell'host del servizio visto dall'interfaccia.
#[derive(Default, Clone)]
pub struct Mirror {
    pub id: String,
    pub session: Option<(String, Instant)>,
}

/// Richieste dell'interfaccia all'host del servizio.
pub enum AgentCmd {
    Decide(u64, bool),
    Kick,
    NewPassword,
    Chat(String),
    /// codice di risposta di chi si collega con un invito
    Reply(String),
}

impl Host {
    pub fn new(config: Config, download_dir: PathBuf, on_change: Box<dyn Fn() + Send + Sync>) -> Arc<Self> {
        Arc::new(Self {
            config: Mutex::new(config),
            temp_password: Mutex::new(new_password()),
            relay_status: Mutex::new("Relay non configurato".into()),
            direct_status: Mutex::new(String::new()),
            relay_ok: AtomicBool::new(false),
            direct_ok: AtomicBool::new(false),
            wan_status: Mutex::new(String::new()),
            wan_ok: AtomicBool::new(false),
            invite: Mutex::new(String::new()),
            beacon: Mutex::new(None),
            session: Mutex::new(None),
            failures: Mutex::new((0, Instant::now())),
            handshakes: AtomicUsize::new(0),
            relay_control: Mutex::new(None),
            download_dir,
            approval: Mutex::new(None),
            approvals: AtomicU64::new(0),
            standby: AtomicBool::new(false),
            mirror: Mutex::new(Mirror::default()),
            forward: Mutex::new(None),
            decision: (Mutex::new(None), Condvar::new()),
            chat: Mutex::new(Vec::new()),
            remote: Mutex::new(None),
            current: Mutex::new(None),
            on_change,
        })
    }

    pub fn start(self: &Arc<Self>) {
        let me = self.clone();
        thread::spawn(move || me.relay_loop());
        let me = self.clone();
        thread::spawn(move || me.direct_loop());
        let me = Arc::downgrade(self);
        thread::spawn(move || Host::wan_loop(me));
    }

    /// Tiene acceso il beacon P2P finché serve: senza servizio, con il P2P permesso e con l'ID
    /// attuale. Lo rifà se cambiano ID o porta, o se la porta giusta torna libera.
    fn wan_loop(me: std::sync::Weak<Host>) {
        let mut tried = Instant::now();
        loop {
            thread::sleep(Duration::from_millis(500));
            let Some(host) = me.upgrade() else { return };
            if host.standby.load(Ordering::SeqCst) {
                // stato e codice arrivano dal servizio
                *host.beacon.lock().unwrap() = None;
                continue;
            }
            let (wanted, id, port) = {
                let c = host.config.lock().unwrap();
                (c.p2p, c.id.clone(), c.direct_port)
            };
            let mut beacon = host.beacon.lock().unwrap();
            if !wanted {
                *beacon = None;
                drop(beacon);
                host.set_wan(false, "Collegamento P2P disattivato: l'ID funziona solo con un relay", "");
                continue;
            }
            // Sulla porta di riserva la rete locale non ci trova: si torna su quella giusta appena
            // si libera (per esempio quando la finestra cede il posto al servizio)
            let free = || std::net::UdpSocket::bind(("0.0.0.0", port)).is_ok();
            let stale = beacon.as_ref().is_some_and(|b| {
                b.id != id || (b.port != port && tried.elapsed() > Duration::from_secs(30) && free())
            });
            if stale {
                *beacon = None;
            }
            if beacon.is_none() {
                tried = Instant::now();
                let weak = me.clone();
                let on_stream: wan::OnStream = Arc::new(move |stream: p2p::P2pStream| {
                    if let Some(h) = weak.upgrade() {
                        let who = stream.peer_addr().ip().to_canonical().to_string();
                        h.incoming(stream, who);
                    }
                });
                match wan::Beacon::start(&id, port, true, on_stream) {
                    Ok(b) => *beacon = Some(b),
                    Err(e) => {
                        drop(beacon);
                        host.set_wan(false, &format!("Rete P2P non disponibile: {e}"), "");
                        thread::sleep(Duration::from_secs(5));
                        continue;
                    }
                }
            }
            let status = beacon.as_ref().map(|b| b.status()).unwrap_or_default();
            drop(beacon);
            host.set_wan(status.online, &status.text, &status.invite);
        }
    }

    fn set_wan(&self, ok: bool, text: &str, invite: &str) {
        self.wan_ok.store(ok, Ordering::SeqCst);
        let a = std::mem::replace(&mut *self.wan_status.lock().unwrap(), text.to_string()) != text;
        let b = std::mem::replace(&mut *self.invite.lock().unwrap(), invite.to_string()) != invite;
        if a || b {
            (self.on_change)();
        }
    }

    /// Codice di risposta incollato dall'utente: si bussa verso chi sta provando a entrare.
    pub fn invite_reply(&self, code: &str) -> Result<(), String> {
        let addrs = wan::parse_reply(code).ok_or("Codice di risposta non valido")?;
        if self.standby.load(Ordering::SeqCst) {
            self.forward_cmd(AgentCmd::Reply(code.trim().to_string()));
            return Ok(());
        }
        match self.beacon.lock().unwrap().as_ref() {
            Some(b) => {
                b.add_reply(&addrs);
                Ok(())
            }
            None => Err("Collegamento P2P non attivo".into()),
        }
    }

    /// Apre o chiude la porta diretta seguendo l'impostazione, senza riavvio.
    fn direct_loop(self: Arc<Self>) {
        let mut listener: Option<TcpListener> = None;
        loop {
            let (direct, port) = {
                let c = self.config.lock().unwrap();
                (c.direct, c.direct_port)
            };
            let mut status = format!("Porta {port} aperta per la rete locale");
            if self.standby.load(Ordering::SeqCst) {
                listener = None;
                status = "Gestito dal servizio di AstroDesk".into();
            } else if !direct {
                listener = None;
                status = "Connessioni dirette disattivate".into();
            } else if listener.is_none() {
                match TcpListener::bind(("0.0.0.0", port)) {
                    Ok(l) if l.set_nonblocking(true).is_ok() => listener = Some(l),
                    _ => status = format!("Porta {port} non disponibile"),
                }
            }
            let changed =
                std::mem::replace(&mut *self.direct_status.lock().unwrap(), status.clone()) != status;
            self.direct_ok.store(listener.is_some(), Ordering::SeqCst);
            if changed {
                (self.on_change)();
            }
            let Some(l) = &listener else {
                thread::sleep(Duration::from_millis(500));
                continue;
            };
            match l.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    self.accept_direct(stream);
                }
                Err(_) => thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    fn accept_direct(self: &Arc<Self>, stream: TcpStream) {
        let peer = stream.peer_addr().map(|a| a.ip().to_string()).unwrap_or_default();
        let _ = stream.set_nodelay(true);
        let me = self.clone();
        thread::spawn(move || me.incoming(stream, peer));
    }

    /// Serve un ascolto già aperto (usato dalle prove).
    pub fn serve_direct(self: Arc<Self>, listener: TcpListener) {
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                thread::sleep(Duration::from_millis(100));
                continue;
            };
            self.accept_direct(stream);
        }
    }

    /// Chiamata dopo aver cambiato l'indirizzo del relay.
    pub fn reconnect_relay(&self) {
        if let Some(s) = self.relay_control.lock().unwrap().take() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }

    fn set_relay_status(&self, text: impl Into<String>, ok: bool) {
        let text = text.into();
        self.relay_ok.store(ok, Ordering::SeqCst);
        if std::mem::replace(&mut *self.relay_status.lock().unwrap(), text.clone()) != text {
            (self.on_change)();
        }
    }

    pub fn relay_loop(self: Arc<Self>) {
        loop {
            let cfg = self.config.lock().unwrap().clone();
            if self.standby.load(Ordering::SeqCst) {
                // lo stato arriva dal servizio (vedi agent_link)
                thread::sleep(Duration::from_millis(500));
                continue;
            }
            if cfg.relay.trim().is_empty() {
                self.set_relay_status("Relay non configurato", false);
            } else if let Err(e) = self.relay_once(&cfg) {
                if self.standby.load(Ordering::SeqCst) {
                    continue;
                }
                self.set_relay_status(format!("Relay non raggiungibile: {e}"), false);
            }
            thread::sleep(Duration::from_secs(2));
        }
    }

    fn relay_once(self: &Arc<Self>, cfg: &Config) -> io::Result<()> {
        let addr = with_port(&cfg.relay, RELAY_PORT);
        let mut s = dial(&addr)?;
        s.set_read_timeout(Some(Duration::from_secs(45)))?;
        *self.relay_control.lock().unwrap() = Some(s.try_clone()?);
        write_line(&mut s, &format!("HOST {} {}", cfg.id, cfg.token))?;
        match read_line(&mut s)?.as_str() {
            "OK" => self.set_relay_status("Online sul relay", true),
            "ERR occupato" => {
                // ID già usato da un altro PC: ne prendiamo uno nuovo
                let mut c = self.config.lock().unwrap();
                c.id = new_id();
                c.save();
                return Ok(());
            }
            other => return Err(io::Error::other(other.to_string())),
        }
        loop {
            let line = read_line(&mut s)?;
            if let Some(sid) = line.strip_prefix("SESSION ") {
                let (me, addr, sid) = (self.clone(), addr.clone(), sid.to_string());
                thread::spawn(move || {
                    let Ok(mut data) = dial(&addr) else { return };
                    let _ = data.set_nodelay(true);
                    if write_line(&mut data, &format!("ACCEPT {sid}")).is_err() {
                        return;
                    }
                    // Già occupato o P2P spento: inutile aprire la via diretta solo per rifiutare
                    let free = me.session.lock().unwrap().is_none() && me.config.lock().unwrap().p2p;
                    let sid = free.then_some(sid.as_str());
                    match p2p::upgrade(&data, sid, p2p::Role::Host, p2p::PUNCH_TIMEOUT) {
                        Ok(Some(direct)) => me.incoming(direct, "p2p".into()),
                        Ok(None) => me.incoming(data, "relay".into()),
                        Err(_) => {}
                    }
                });
            }
        }
    }

    /// Autentica una connessione in arrivo e avvia la sessione.
    fn incoming(self: Arc<Self>, stream: impl Stream + 'static, who: String) {
        if self.session.lock().unwrap().is_some() {
            return refuse(stream, 2);
        }
        if self.handshakes.fetch_add(1, Ordering::SeqCst) >= 4 {
            self.handshakes.fetch_sub(1, Ordering::SeqCst);
            return;
        }
        let result = self.authenticate(stream, &who);
        self.handshakes.fetch_sub(1, Ordering::SeqCst);
        if let Some((mut writer, reader, slot)) = result {
            // Con la password temporanea decide l'utente davanti al PC
            let ask = slot == 0 && self.config.lock().unwrap().ask_approval;
            if !ask || self.ask_approval(&mut writer, &who) {
                self.chat.lock().unwrap().clear();
                run_session(&self, writer, reader);
            } else {
                let _ =
                    writer.send(&Msg::Notice("L'utente del PC remoto ha rifiutato la connessione".into()));
                writer.close();
            }
            *self.current.lock().unwrap() = None;
            *self.remote.lock().unwrap() = None;
            *self.session.lock().unwrap() = None;
            // Nuova password temporanea dopo ogni sessione
            *self.temp_password.lock().unwrap() = new_password();
            (self.on_change)();
        }
    }

    /// Mostra la richiesta e aspetta la risposta (al massimo 60 s, poi è un no).
    fn ask_approval(&self, writer: &mut SecureWriter, who: &str) -> bool {
        if writer.send(&Msg::Waiting).is_err() {
            return false;
        }
        *self.decision.0.lock().unwrap() = None;
        let id = self.approvals.fetch_add(1, Ordering::SeqCst) + 1;
        *self.approval.lock().unwrap() = Some((id, who.to_string()));
        (self.on_change)();
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut answer = self.decision.0.lock().unwrap();
        while answer.is_none() && Instant::now() < deadline {
            answer = self.decision.1.wait_timeout(answer, Duration::from_millis(500)).unwrap().0;
        }
        let allowed = answer.take() == Some(true);
        drop(answer);
        *self.approval.lock().unwrap() = None;
        (self.on_change)();
        allowed && writer.send(&Msg::Accepted).is_ok()
    }

    /// Provenienza di chi chiede di entrare, se c'è una richiesta aperta.
    pub fn pending_approval(&self) -> Option<String> {
        self.approval.lock().unwrap().as_ref().map(|a| a.1.clone())
    }

    /// Richiesta aperta con il suo numero (per l'interfaccia collegata al servizio).
    pub fn pending_request(&self) -> Option<(u64, String)> {
        self.approval.lock().unwrap().clone()
    }

    /// Usata in standby: copia la richiesta aperta nel servizio.
    pub fn set_pending_request(&self, request: Option<(u64, String)>) {
        *self.approval.lock().unwrap() = request;
    }

    /// Risposta dell'utente alla richiesta di accesso.
    pub fn decide(&self, allow: bool) {
        if self.standby.load(Ordering::SeqCst) {
            let id = self.approval.lock().unwrap().take().map(|a| a.0);
            if let Some(id) = id {
                self.forward_cmd(AgentCmd::Decide(id, allow));
            }
            return;
        }
        *self.decision.0.lock().unwrap() = Some(allow);
        self.decision.1.notify_all();
    }

    /// Decisione arrivata dall'interfaccia: vale solo per la richiesta indicata.
    pub fn decide_request(&self, id: u64, allow: bool) {
        if self.approval.lock().unwrap().as_ref().is_some_and(|a| a.0 == id) {
            self.decide(allow);
        }
    }

    fn forward_cmd(&self, cmd: AgentCmd) {
        if let Some(f) = self.forward.lock().unwrap().as_ref() {
            f(cmd);
        }
    }

    /// Nuova password temporanea (anche quella del servizio, se è lui a fare da host).
    pub fn new_temp_password(&self) {
        if self.standby.load(Ordering::SeqCst) {
            self.forward_cmd(AgentCmd::NewPassword);
        } else {
            *self.temp_password.lock().unwrap() = new_password();
        }
    }

    /// ID da mostrare: quello del servizio se è attivo.
    pub fn shown_id(&self) -> String {
        if self.standby.load(Ordering::SeqCst) {
            let id = self.mirror.lock().unwrap().id.clone();
            if !id.is_empty() {
                return id;
            }
        }
        self.config.lock().unwrap().id.clone()
    }

    /// Scrive nella chat della sessione in corso.
    pub fn send_chat(&self, text: &str) {
        if self.standby.load(Ordering::SeqCst) {
            self.forward_cmd(AgentCmd::Chat(text.to_string()));
            return;
        }
        let current = self.current.lock().unwrap().clone();
        if let Some(s) = current {
            if s.send(&Msg::Chat(text.to_string())) {
                self.chat.lock().unwrap().push((true, text.to_string()));
            }
        }
    }

    fn authenticate(
        &self,
        stream: impl Stream + 'static,
        who: &str,
    ) -> Option<(SecureWriter, SecureReader, usize)> {
        {
            // Il tentativo conta subito: così non si aggira il blocco in parallelo
            let mut f = self.failures.lock().unwrap();
            if f.0 >= MAX_FAILURES {
                if f.1.elapsed() < LOCKOUT {
                    drop(f);
                    refuse(stream, 1);
                    return None;
                }
                f.0 = 0;
            }
            f.0 += 1;
            f.1 = Instant::now();
        }
        let mut passwords = vec![self.temp_password.lock().unwrap().clone()];
        let fixed = self.config.lock().unwrap().fixed_password.clone();
        if fixed.len() >= 8 {
            passwords.push(fixed);
        }
        let socket = stream.try_clone_box().ok()?;
        let channel = handshake_host(stream, &passwords).ok()?;
        self.failures.lock().unwrap().0 = 0;
        let mut session = self.session.lock().unwrap();
        if session.is_some() {
            return None;
        }
        *session = Some((who.to_string(), socket, Instant::now()));
        drop(session);
        (self.on_change)();
        Some(channel)
    }

    /// Provenienza e durata della sessione attiva.
    pub fn active_session(&self) -> Option<(String, Duration)> {
        if self.standby.load(Ordering::SeqCst) {
            return self.mirror.lock().unwrap().session.as_ref().map(|s| (s.0.clone(), s.1.elapsed()));
        }
        self.session.lock().unwrap().as_ref().map(|s| (s.0.clone(), s.2.elapsed()))
    }

    /// Chiude la sessione di questa finestra (quando subentra il servizio).
    pub fn kick_local(&self) {
        if let Some((_, s, _)) = self.session.lock().unwrap().as_ref() {
            s.shutdown();
        }
    }

    /// Pulsante "Disconnetti" dell'host.
    pub fn kick(&self) {
        if self.standby.load(Ordering::SeqCst) {
            self.forward_cmd(AgentCmd::Kick);
            return;
        }
        if let Some((_, s, _)) = self.session.lock().unwrap().as_ref() {
            s.shutdown();
        }
        // Anche una richiesta in attesa viene chiusa
        self.decide(false);
    }
}

/// Stato condiviso tra il thread che legge e quello che trasmette lo schermo.
struct Shared {
    writer: Mutex<SecureWriter>,
    alive: AtomicBool,
    monitor: AtomicUsize,
    quality: AtomicUsize,
    reset: AtomicBool,
    in_flight: (Mutex<u32>, Condvar),
    clipboard: Mutex<String>,
    allow_clipboard: AtomicBool,
    sending: AtomicBool,
    /// il viewer sa decodificare H.264
    h264: AtomicBool,
    /// il viewer ha perso il filo del video: serve un keyframe
    keyframe: AtomicBool,
}

impl Shared {
    fn send(&self, msg: &Msg) -> bool {
        let ok = self.writer.lock().unwrap().send(msg).is_ok();
        if !ok {
            self.stop();
        }
        ok
    }

    fn stop(&self) {
        self.alive.store(false, Ordering::SeqCst);
        self.in_flight.1.notify_all();
    }
}

fn run_session(host: &Host, writer: SecureWriter, mut reader: SecureReader) {
    let shared = Arc::new(Shared {
        writer: Mutex::new(writer),
        alive: AtomicBool::new(true),
        monitor: AtomicUsize::new(0),
        quality: AtomicUsize::new(65),
        reset: AtomicBool::new(true),
        in_flight: (Mutex::new(0), Condvar::new()),
        clipboard: Mutex::new(String::new()),
        allow_clipboard: AtomicBool::new(false),
        sending: AtomicBool::new(false),
        h264: AtomicBool::new(false),
        keyframe: AtomicBool::new(false),
    });
    *host.current.lock().unwrap() = Some(shared.clone());
    shared.send(&Msg::Hello(my_hello()));
    let video = {
        let s = shared.clone();
        thread::spawn(move || stream_screen(&s))
    };
    let clip = {
        let s = shared.clone();
        thread::spawn(move || watch_clipboard(&s))
    };

    let mut input = Injector::default();
    let mut files = Receiver::new(host.download_dir.clone());
    let mut sent_permissions = None;
    // audio del PC: parte solo se il viewer lo chiede
    let mut sound: Option<crate::audio::Capture> = None;
    while shared.alive.load(Ordering::SeqCst) {
        let Ok(msg) = reader.recv() else { break };
        // Come agent del servizio: segue il desktop attivo (UAC, blocco) anche per l'input
        #[cfg(windows)]
        crate::service::follow_input_desktop();
        // I permessi si possono cambiare anche a sessione aperta
        let (can_input, can_clipboard, can_files) = {
            let c = host.config.lock().unwrap();
            (c.allow_input, c.allow_clipboard, c.allow_files)
        };
        if sent_permissions != Some((can_input, can_clipboard, can_files)) {
            sent_permissions = Some((can_input, can_clipboard, can_files));
            shared.allow_clipboard.store(can_clipboard, Ordering::SeqCst);
            if !can_input {
                input.release_all();
            }
            shared.send(&Msg::Permissions { input: can_input, clipboard: can_clipboard, files: can_files });
        }
        let area = || {
            let list = capture::monitors();
            list.get(shared.monitor.load(Ordering::SeqCst)).or(list.first()).copied()
        };
        match msg {
            Msg::MouseMove { .. }
            | Msg::MouseButton { .. }
            | Msg::Wheel { .. }
            | Msg::Key { .. }
            | Msg::SecureAttention
                if !can_input => {}
            Msg::Clipboard(_) if !can_clipboard => {}
            Msg::FileStart { .. } | Msg::FileInFolder { .. } | Msg::GetFile(_) | Msg::GetFolder(_)
                if !can_files =>
            {
                shared.send(&Msg::Notice("Il PC remoto non permette i file".into()));
            }
            Msg::ListDir(path) if !can_files => {
                shared.send(&Msg::Dir { path, entries: Err("Il PC remoto non permette i file".into()) });
            }
            Msg::MouseMove { x, y } => {
                if let Some(a) = area() {
                    input.move_to(a, x, y);
                }
            }
            Msg::MouseButton { button, down, x, y } => {
                if let Some(a) = area() {
                    input.move_to(a, x, y);
                    input.button(button, down);
                }
            }
            Msg::Wheel { dx, dy } => input.wheel(dx, dy),
            Msg::Key { scan, extended, down } => input.key(scan, extended, down),
            Msg::ReleaseAll => input.release_all(),
            Msg::SelectMonitor(i) => {
                shared.monitor.store(i, Ordering::SeqCst);
                shared.reset.store(true, Ordering::SeqCst);
            }
            Msg::Quality(q) => {
                shared.quality.store(q.clamp(20, 95) as usize, Ordering::SeqCst);
                shared.reset.store(true, Ordering::SeqCst);
            }
            Msg::FrameAck => {
                let mut n = shared.in_flight.0.lock().unwrap();
                *n = n.saturating_sub(1);
                shared.in_flight.1.notify_all();
            }
            Msg::Clipboard(text) => {
                *shared.clipboard.lock().unwrap() = text.clone();
                if let Ok(mut c) = arboard::Clipboard::new() {
                    let _ = c.set_text(text);
                }
            }
            Msg::FileStart { name, size } => {
                if let Err(e) = files.start(&name, size) {
                    shared.send(&Msg::Notice(format!("Impossibile salvare il file: {e}")));
                }
            }
            Msg::FileChunk(data) => {
                if let Err(e) = files.chunk(&data) {
                    shared.send(&Msg::Notice(format!("Invio fallito: {e}")));
                }
            }
            Msg::FileEnd => {
                if let Some(path) = files.end().filter(|_| !files.last_in_folder) {
                    shared.send(&Msg::Notice(format!("File ricevuto: {}", path.display())));
                }
            }
            Msg::ListDir(path) => {
                // In un thread: un disco di rete lento non deve bloccare mouse e tastiera
                let s = shared.clone();
                thread::spawn(move || {
                    let entries = list_dir(&path).map_err(|e| e.to_string());
                    s.send(&Msg::Dir { path, entries });
                });
            }
            Msg::GetFile(path) => {
                if shared.sending.swap(true, Ordering::SeqCst) {
                    shared.send(&Msg::Notice("Aspetta la fine del download in corso".into()));
                    continue;
                }
                let s = shared.clone();
                thread::spawn(move || {
                    let result = send_file(&s.writer, Path::new(&path), &s.alive, |_, _| {});
                    s.sending.store(false, Ordering::SeqCst);
                    if let Err(e) = result {
                        s.send(&Msg::Notice(format!("Download fallito: {e}")));
                    }
                });
            }
            Msg::Ping(n) => {
                shared.send(&Msg::Pong(n));
            }
            Msg::Hello(h) => {
                if h.codecs.iter().any(|c| c == "h264") {
                    shared.h264.store(true, Ordering::SeqCst);
                    shared.reset.store(true, Ordering::SeqCst);
                }
                *host.remote.lock().unwrap() = Some(h);
                (host.on_change)();
            }
            Msg::RequestKeyframe => shared.keyframe.store(true, Ordering::SeqCst),
            Msg::AudioEnable(on) => {
                if !on {
                    sound = None;
                } else if sound.is_none() {
                    // Weak: la cattura non deve tenere in vita la sessione
                    let weak = Arc::downgrade(&shared);
                    sound = crate::audio::Capture::start(move |c| {
                        if let Some(s) = weak.upgrade() {
                            s.send(&Msg::Audio { rate: c.rate, channels: c.channels, data: c.data });
                        }
                    });
                    if sound.is_none() {
                        shared.send(&Msg::Notice("Audio non disponibile sul PC remoto".into()));
                    }
                }
            }
            Msg::SecureAttention => {
                #[cfg(windows)]
                let sent = crate::service::send_sas();
                #[cfg(not(windows))]
                let sent = false;
                if !sent {
                    shared.send(&Msg::Notice("Serve il servizio di AstroDesk sul PC remoto".into()));
                }
            }
            Msg::Chat(text) => {
                let text: String = text.chars().take(4000).collect();
                host.chat.lock().unwrap().push((false, text));
                (host.on_change)();
            }
            Msg::FileInFolder { path, size } => {
                if let Err(e) = files.start_in_folder(&path, size) {
                    shared.send(&Msg::Notice(format!("Impossibile salvare {path}: {e}")));
                }
            }
            Msg::GetFolder(path) => {
                if shared.sending.swap(true, Ordering::SeqCst) {
                    shared.send(&Msg::Notice("Aspetta la fine del download in corso".into()));
                    continue;
                }
                let s = shared.clone();
                thread::spawn(move || {
                    let result = send_folder(&s.writer, Path::new(&path), &s.alive, |_, _, _| {});
                    s.sending.store(false, Ordering::SeqCst);
                    match result {
                        Ok((name, n)) => s.send(&Msg::Notice(format!("Cartella {name} inviata ({n} file)"))),
                        Err(e) => s.send(&Msg::Notice(format!("Download fallito: {e}"))),
                    };
                });
            }
            _ => {}
        }
    }
    drop(files);
    drop(sound);
    shared.stop();
    shared.writer.lock().unwrap().close();
    let _ = video.join();
    let _ = clip.join();
}

fn stream_screen(s: &Shared) {
    let mut grabber: Option<Grabber> = None;
    let mut prev: Vec<u8> = Vec::new();
    let mut last_send = Instant::now();
    let mut blocked = false;
    let mut encoder: Option<(Encoder, usize, usize)> = None;
    // fotogrammi uguali di fila: i primi servono a rendere nitida l'immagine ferma
    let mut still = 0u32;
    while s.alive.load(Ordering::SeqCst) {
        let start = Instant::now();
        #[cfg(windows)]
        if crate::service::follow_input_desktop() {
            grabber = None;
            s.reset.store(true, Ordering::SeqCst);
        }
        // Non accodare fotogrammi se la rete è lenta
        {
            let n = s.in_flight.0.lock().unwrap();
            if *n >= MAX_IN_FLIGHT {
                let _ = s.in_flight.1.wait_timeout(n, Duration::from_millis(200));
                if last_send.elapsed() > Duration::from_secs(3) {
                    last_send = Instant::now();
                    s.send(&Msg::Ping(0));
                }
                continue;
            }
        }
        let list = capture::monitors();
        let index = s.monitor.load(Ordering::SeqCst).min(list.len().saturating_sub(1));
        let Some(&area) = list.get(index) else {
            thread::sleep(Duration::from_millis(500));
            continue;
        };
        let resized = grabber
            .as_ref()
            .is_none_or(|g| (g.area.x, g.area.y, g.area.w, g.area.h) != (area.x, area.y, area.w, area.h));
        if s.reset.swap(false, Ordering::SeqCst) || resized {
            grabber = Grabber::new(area);
            prev.clear();
            encoder = None;
            let list = list.iter().map(|a| Monitor { width: a.w as u32, height: a.h as u32 }).collect();
            s.send(&Msg::Monitors { list, current: index });
        }
        match grabber.as_mut().and_then(|g| g.grab()) {
            Some(shot) => {
                blocked = false;
                // La dimensione viene dalla cattura: su Mac Retina sono più pixel dell'area
                let (w, h, now) = (shot.width, shot.height, shot.data);
                if s.h264.load(Ordering::SeqCst) {
                    if send_h264(s, &mut encoder, &mut prev, &mut still, w, h, now) {
                        last_send = Instant::now();
                    }
                    if s.h264.load(Ordering::SeqCst) {
                        if last_send.elapsed() > Duration::from_secs(3) {
                            last_send = Instant::now();
                            s.send(&Msg::Ping(0));
                        }
                        thread::sleep(FRAME_TIME.saturating_sub(start.elapsed()));
                        continue;
                    }
                    // codificatore non disponibile a questa dimensione: si torna al JPEG
                    prev.clear();
                }
                let rects = capture::changed(&prev, now, w, h);
                if !rects.is_empty() {
                    let tiles = capture::encode(now, w, &rects, s.quality.load(Ordering::SeqCst) as u8);
                    prev.clear();
                    prev.extend_from_slice(now);
                    *s.in_flight.0.lock().unwrap() += 1;
                    s.send(&Msg::Frame { width: w as u32, height: h as u32, tiles });
                    last_send = Instant::now();
                }
            }
            None => {
                if !blocked {
                    blocked = true;
                    s.send(&Msg::Notice(
                        if cfg!(target_os = "macos") {
                            "Schermo non visibile: concedi a AstroDesk il permesso Registrazione schermo"
                        } else {
                            "Schermo protetto (UAC o blocco): non visibile"
                        }
                        .into(),
                    ));
                }
                grabber = None;
                thread::sleep(Duration::from_millis(500));
            }
        }
        if last_send.elapsed() > Duration::from_secs(3) {
            last_send = Instant::now();
            s.send(&Msg::Ping(0));
        }
        thread::sleep(FRAME_TIME.saturating_sub(start.elapsed()));
    }
}

/// Bitrate H.264 per il livello di qualità scelto nel viewer.
fn bitrate(quality: usize) -> u32 {
    match quality {
        0..=50 => 1500,
        51..=80 => 3500,
        _ => 7000,
    }
}

/// Codifica e invia un fotogramma H.264 se serve. True se ha inviato qualcosa.
/// Se il codificatore non si può creare spegne H.264 per questa sessione.
fn send_h264(
    s: &Shared,
    encoder: &mut Option<(Encoder, usize, usize)>,
    prev: &mut Vec<u8>,
    still: &mut u32,
    w: usize,
    h: usize,
    now: &[u8],
) -> bool {
    let force = s.keyframe.swap(false, Ordering::SeqCst);
    if prev.as_slice() == now {
        *still += 1;
    } else {
        *still = 0;
        prev.clear();
        prev.extend_from_slice(now);
    }
    // schermo fermo: dopo qualche fotogramma di rifinitura non si manda più nulla
    if *still > 8 && !force {
        return false;
    }
    if encoder.as_ref().is_none_or(|e| (e.1, e.2) != (w, h)) {
        *encoder = Encoder::new(w, h, bitrate(s.quality.load(Ordering::SeqCst))).map(|e| (e, w, h));
        if encoder.is_none() {
            s.h264.store(false, Ordering::SeqCst);
            return false;
        }
    }
    let Some((e, _, _)) = encoder.as_mut() else { return false };
    let Some((data, key)) = e.encode(now, force) else { return false };
    if data.is_empty() {
        return false;
    }
    *s.in_flight.0.lock().unwrap() += 1;
    s.send(&Msg::Video { width: w as u32, height: h as u32, key, data });
    true
}

fn watch_clipboard(s: &Shared) {
    let Ok(mut clip) = arboard::Clipboard::new() else { return };
    // Il contenuto già presente alla connessione non viene inviato
    let mut last = clip.get_text().unwrap_or_default();
    while s.alive.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(500));
        let Ok(text) = clip.get_text() else { continue };
        if text == last {
            continue;
        }
        last = text.clone();
        let received = s.clipboard.lock().unwrap().clone();
        if text != received && s.allow_clipboard.load(Ordering::SeqCst) && text.len() <= 1_000_000 {
            s.send(&Msg::Clipboard(text));
        }
    }
}
