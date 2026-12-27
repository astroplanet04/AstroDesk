//! Lato controllato: presenza sulla rete P2P (DHT), relay facoltativo, ascolto diretto e sessione.

use crate::capture::{self, Grabber};
use crate::config::{new_id, new_password, Config};
use crate::flow::Flow;
use crate::input::Injector;
pub use crate::net::{dial, my_hello, with_port};
use crate::transfer::{list_dir, send_file, send_folder, Receiver};
use crate::video::Encoder;
use crate::{p2p, wan};
use astro_protocol::*;
use std::io;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MAX_FAILURES: u32 = 5;
const LOCKOUT: Duration = Duration::from_secs(60);
/// 60 fotogrammi al secondo al massimo: si scende da soli se la CPU o la rete non reggono.
const FRAME_TIME: Duration = Duration::from_micros(16_667);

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
    /// chiave di accesso sempre attivo da consegnare appena il viewer della sessione manda il suo
    /// Hello; true = toglierla dai fidati se la sessione finisce senza averla consegnata
    trust_next: Mutex<Option<(String, bool)>>,
    /// dispositivo fidato della sessione in corso (identificativo)
    pub trusted_session: Mutex<Option<String>>,
    /// dispositivo fidato appena aggiunto che aspetta il nome del PC remoto
    name_pending: Mutex<Option<String>>,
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
    /// chiave di accesso sempre attivo da consegnare a chi controlla
    Trust(String),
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
            trust_next: Mutex::new(None),
            trusted_session: Mutex::new(None),
            name_pending: Mutex::new(None),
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
        if let Some((mut writer, reader, slot, device)) = result {
            // Un dispositivo fidato entra senza conferma: è il senso dell'accesso sempre attivo
            if let Some(id) = device {
                let mut c = self.config.lock().unwrap();
                if let Some(d) = c.trusted.iter_mut().find(|d| d.id == id) {
                    d.last = crate::config::now();
                }
                c.save();
                drop(c);
                *self.trusted_session.lock().unwrap() = Some(id);
            }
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
            *self.trusted_session.lock().unwrap() = None;
            // Chiave mai consegnata (viewer vecchio o sessione finita prima): non deve restare
            let unsent = self.trust_next.lock().unwrap().take();
            if let Some((token, true)) = unsent {
                self.revoke(&Config::trusted_id(&token).unwrap_or_default());
            }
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
    ) -> Option<(SecureWriter, SecureReader, usize, Option<String>)> {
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
        let lookup = |id: &[u8; 8]| self.config.lock().unwrap().trusted_key(id);
        let (writer, reader, slot, device) = handshake_host_trusted(stream, &passwords, lookup).ok()?;
        let device = device.map(|id| id.iter().map(|b| format!("{b:02x}")).collect());
        self.failures.lock().unwrap().0 = 0;
        let mut session = self.session.lock().unwrap();
        if session.is_some() {
            return None;
        }
        *session = Some((who.to_string(), socket, Instant::now()));
        drop(session);
        (self.on_change)();
        Some((writer, reader, slot, device))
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

    /// "Accetta sempre": accetta la richiesta aperta e dà a quel dispositivo l'accesso sempre attivo.
    pub fn allow_always(&self) {
        let who = self.pending_approval().unwrap_or_default();
        self.trust_session(&who);
        self.decide(true);
    }

    /// Dà al dispositivo della sessione (in corso o in arrivo) una chiave per tornare quando
    /// vuole senza conferma. La chiave nasce qui, nella configurazione dell'utente: in standby
    /// arriva al servizio con le altre impostazioni.
    pub fn trust_session(&self, who: &str) {
        let name = self.remote.lock().unwrap().as_ref().map(|h| h.name.clone()).filter(|n| !n.is_empty());
        let token = {
            let mut c = self.config.lock().unwrap();
            let token = c.add_trusted(name.as_deref().unwrap_or(who));
            c.save();
            token
        };
        let id = Config::trusted_id(&token);
        if name.is_none() {
            *self.name_pending.lock().unwrap() = id.clone();
        }
        *self.trusted_session.lock().unwrap() = id;
        if self.standby.load(Ordering::SeqCst) {
            self.forward_cmd(AgentCmd::Trust(token));
        } else {
            self.deliver_trust(token, true);
        }
        (self.on_change)();
    }

    /// Consegna la chiave al viewer della sessione appena si sa che può conservarla.
    /// `owned`: la chiave è nella configurazione di questo host, da togliere se non arriva.
    pub fn deliver_trust(&self, token: String, owned: bool) {
        let current = self.current.lock().unwrap().clone();
        match current.filter(|s| s.hello.load(Ordering::SeqCst)) {
            Some(s) => self.send_trust(&s, token, owned),
            None => *self.trust_next.lock().unwrap() = Some((token, owned)),
        }
    }

    fn send_trust(&self, s: &Shared, token: String, owned: bool) {
        if s.trust_caps.load(Ordering::SeqCst) {
            s.send(&Msg::Trusted(token));
        } else {
            s.send(&Msg::Notice("Aggiorna AstroDesk per usare l'accesso sempre attivo".into()));
            if owned {
                // la sessione resta: è solo la chiave che non può arrivare
                *self.trusted_session.lock().unwrap() = None;
                self.revoke(&Config::trusted_id(&token).unwrap_or_default());
            }
        }
    }

    /// Toglie l'accesso sempre attivo a un dispositivo; se è collegato ora la sessione si chiude.
    pub fn revoke(&self, id: &str) {
        let mut c = self.config.lock().unwrap();
        let before = c.trusted.len();
        c.trusted.retain(|d| d.id != id);
        if c.trusted.len() != before {
            c.save();
        }
        drop(c);
        if self.trusted_session.lock().unwrap().as_deref() == Some(id) {
            self.kick();
        }
        (self.on_change)();
    }

    /// Dà al dispositivo appena aggiunto il nome del PC remoto, quando arriva.
    pub fn fill_trusted_name(&self) {
        let Some(name) =
            self.remote.lock().unwrap().as_ref().map(|h| h.name.clone()).filter(|n| !n.is_empty())
        else {
            return;
        };
        let Some(id) = self.name_pending.lock().unwrap().take() else { return };
        let mut c = self.config.lock().unwrap();
        if let Some(d) = c.trusted.iter_mut().find(|d| d.id == id) {
            d.name = name.chars().take(80).collect();
            c.save();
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
    /// la codifica deve ripartire da zero (nuovo encoder, keyframe)
    reset: AtomicBool,
    /// la cattura deve ripartire (monitor scelto, codec cambiato)
    recapture: AtomicBool,
    /// fotogrammi in viaggio, bitrate e risoluzione: vedi `flow`
    flow: (Mutex<Flow>, Condvar),
    clipboard: Mutex<String>,
    allow_clipboard: AtomicBool,
    sending: AtomicBool,
    /// il viewer sa decodificare H.264
    h264: AtomicBool,
    /// il viewer ha perso il filo del video: serve un keyframe
    keyframe: AtomicBool,
    /// è arrivato l'Hello del viewer, e sa conservare una chiave di accesso sempre attivo
    hello: AtomicBool,
    trust_caps: AtomicBool,
    /// ricerca di file in corso: una nuova ferma la precedente
    search: AtomicU32,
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
        self.flow.1.notify_all();
    }
}

fn run_session(host: &Host, writer: SecureWriter, mut reader: SecureReader) {
    let shared = Arc::new(Shared {
        writer: Mutex::new(writer),
        alive: AtomicBool::new(true),
        monitor: AtomicUsize::new(0),
        quality: AtomicUsize::new(65),
        reset: AtomicBool::new(true),
        recapture: AtomicBool::new(true),
        flow: (Mutex::new(Flow::new(limits(65).0, Instant::now())), Condvar::new()),
        clipboard: Mutex::new(String::new()),
        allow_clipboard: AtomicBool::new(false),
        sending: AtomicBool::new(false),
        h264: AtomicBool::new(false),
        keyframe: AtomicBool::new(false),
        hello: AtomicBool::new(false),
        trust_caps: AtomicBool::new(false),
        search: AtomicU32::new(0),
    });
    *host.current.lock().unwrap() = Some(shared.clone());
    capture::POINTER_FALLBACK.store(false, Ordering::Relaxed);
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
            | Msg::MouseRelative { .. }
            | Msg::Click { .. }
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
            Msg::Search { id, .. } if !can_files => {
                shared.send(&Msg::Notice("Il PC remoto non permette i file".into()));
                shared.send(&Msg::Found { id, hits: Vec::new(), done: true });
            }
            Msg::Search { id, root, query } => {
                shared.search.store(id, Ordering::SeqCst);
                if query.trim().is_empty() {
                    continue;
                }
                // In un thread: si possono scorrere molte cartelle, mouse e tastiera non aspettano
                let s = shared.clone();
                thread::spawn(move || {
                    let going = || s.alive.load(Ordering::SeqCst) && s.search.load(Ordering::SeqCst) == id;
                    crate::transfer::search(&root, &query, &going, &mut |hits, done| {
                        if going() {
                            s.send(&Msg::Found { id, hits, done });
                        }
                    });
                });
            }
            Msg::MouseMove { x, y } => {
                capture::POINTER_FALLBACK.store(true, Ordering::Relaxed);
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
            Msg::MouseRelative { dx, dy } => {
                capture::POINTER_FALLBACK.store(false, Ordering::Relaxed);
                input.move_by(dx.into(), dy.into());
            }
            Msg::Click { button, down } => input.button(button, down),
            Msg::Wheel { dx, dy } => input.wheel(dx, dy),
            Msg::Key { scan, extended, down } => input.key(scan, extended, down),
            Msg::ReleaseAll => input.release_all(),
            Msg::SelectMonitor(i) => {
                shared.monitor.store(i, Ordering::SeqCst);
                shared.recapture.store(true, Ordering::SeqCst);
            }
            Msg::Quality(q) => {
                let q = q.clamp(20, 95) as usize;
                shared.quality.store(q, Ordering::SeqCst);
                // Cambia solo il tetto: bitrate e risoluzione si adattano senza ripartire
                shared.flow.0.lock().unwrap().set_cap(limits(q).0);
            }
            Msg::FrameAck => {
                shared.flow.0.lock().unwrap().on_ack(Instant::now());
                shared.flow.1.notify_all();
            }
            Msg::Clipboard(text) => {
                *shared.clipboard.lock().unwrap() = text.clone();
                crate::clipboard::set(text);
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
                    shared.recapture.store(true, Ordering::SeqCst);
                }
                shared.trust_caps.store(h.codecs.iter().any(|c| c == TRUST_CAPS), Ordering::SeqCst);
                shared.hello.store(true, Ordering::SeqCst);
                *host.remote.lock().unwrap() = Some(h);
                let pending = host.trust_next.lock().unwrap().take();
                if let Some((token, owned)) = pending {
                    host.send_trust(&shared, token, owned);
                }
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

/// Ultimo fotogramma catturato, in attesa della codifica.
struct Captured {
    data: Vec<u8>,
    width: usize,
    height: usize,
}

/// Passaggio tra il thread che cattura e quello che codifica: resta solo il più recente.
#[derive(Default)]
struct Latest {
    frame: Mutex<Option<Captured>>,
    ready: Condvar,
    /// buffer già usati, da riempire di nuovo senza allocare 8 MB a fotogramma
    spare: Mutex<Vec<Vec<u8>>>,
}

/// Cattura e codifica lavorano in parallelo: mentre la GPU copia lo schermo (su una scheda
/// integrata anche 10-20 ms di attesa) la CPU codifica il fotogramma precedente. Così il ritmo
/// dipende dal più lento dei due, non dalla somma.
fn stream_screen(s: &Arc<Shared>) {
    let latest = Arc::new(Latest::default());
    let grab = {
        let (s, latest) = (s.clone(), latest.clone());
        thread::spawn(move || capture_loop(&s, &latest))
    };
    let mut prev: Vec<u8> = Vec::new();
    let mut last_send = Instant::now();
    let mut video = Video::default();
    while s.alive.load(Ordering::SeqCst) {
        if last_send.elapsed() > Duration::from_secs(3) {
            last_send = Instant::now();
            s.send(&Msg::Ping(0));
        }
        // Non accodare fotogrammi oltre quelli che coprono la latenza: sarebbero immagini vecchie
        {
            let now = Instant::now();
            let mut flow = s.flow.0.lock().unwrap();
            flow.expire(now);
            if !flow.can_send(now, FRAME_TIME) {
                let _ = s.flow.1.wait_timeout(flow, Duration::from_millis(100));
                continue;
            }
        }
        let frame = {
            let mut slot = latest.frame.lock().unwrap();
            if slot.is_none() {
                slot = latest.ready.wait_timeout(slot, Duration::from_millis(100)).unwrap().0;
            }
            slot.take()
        };
        let Some(Captured { data, width: w, height: h }) = frame else { continue };
        if s.reset.swap(false, Ordering::SeqCst) {
            prev.clear();
            video.encoder = None;
        }
        if s.h264.load(Ordering::SeqCst) {
            if video.send(s, &mut prev, w, h, &data) {
                last_send = Instant::now();
            }
            if !s.h264.load(Ordering::SeqCst) {
                // codificatore non disponibile a questa dimensione: si torna al JPEG
                prev.clear();
            }
        } else {
            let rects = capture::changed(&prev, &data, w, h);
            if !rects.is_empty() {
                let tiles = capture::encode(&data, w, &rects, s.quality.load(Ordering::SeqCst) as u8);
                prev.clear();
                prev.extend_from_slice(&data);
                let bytes = tiles.iter().map(|t| t.jpeg.len()).sum();
                s.flow.0.lock().unwrap().on_sent(bytes, Instant::now());
                s.send(&Msg::Frame { width: w as u32, height: h as u32, tiles });
                last_send = Instant::now();
            }
        }
        latest.spare.lock().unwrap().push(data);
    }
    latest.ready.notify_all();
    let _ = grab.join();
}

/// Thread di cattura: segue monitor, desktop attivo e schermo bloccato, e lascia in `latest`
/// un fotogramma ogni 16 ms al massimo.
fn capture_loop(s: &Shared, latest: &Latest) {
    if let Some(size) = std::env::var("ADSK_FAKE_SCREEN").ok().and_then(|v| parse_size(&v)) {
        return fake_screen(s, latest, size);
    }
    let mut grabber: Option<Grabber> = None;
    let mut blocked = false;
    while s.alive.load(Ordering::SeqCst) {
        let start = Instant::now();
        // Come agent del servizio: segue il desktop attivo (UAC, blocco); vale per questo thread
        #[cfg(windows)]
        if crate::service::follow_input_desktop() {
            grabber = None;
        }
        let list = capture::monitors();
        let index = s.monitor.load(Ordering::SeqCst).min(list.len().saturating_sub(1));
        let Some(&area) = list.get(index) else {
            thread::sleep(Duration::from_millis(500));
            continue;
        };
        let moved = grabber
            .as_ref()
            .is_none_or(|g| (g.area.x, g.area.y, g.area.w, g.area.h) != (area.x, area.y, area.w, area.h));
        if moved || s.recapture.swap(false, Ordering::SeqCst) {
            grabber = Grabber::new(area);
            // Anche la codifica riparte da zero (keyframe)
            s.reset.store(true, Ordering::SeqCst);
            let list = list.iter().map(|a| Monitor { width: a.w as u32, height: a.h as u32 }).collect();
            s.send(&Msg::Monitors { list, current: index });
        }
        match grabber.as_mut().and_then(|g| g.grab()) {
            Some(shot) => {
                blocked = false;
                let mut data = latest.spare.lock().unwrap().pop().unwrap_or_default();
                data.clear();
                data.extend_from_slice(shot.data);
                // La dimensione viene dalla cattura: su Mac Retina sono più pixel dell'area
                let frame = Captured { data, width: shot.width, height: shot.height };
                let old = latest.frame.lock().unwrap().replace(frame);
                latest.ready.notify_one();
                if let Some(old) = old {
                    latest.spare.lock().unwrap().push(old.data);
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
        thread::sleep(FRAME_TIME.saturating_sub(start.elapsed()));
    }
}

/// "1920x1080" -> (1920, 1080)
fn parse_size(text: &str) -> Option<(usize, usize)> {
    let (w, h) = text.split_once('x')?;
    let (w, h) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    ((16..=3840).contains(&w) && (16..=2160).contains(&h)).then_some((w, h))
}

/// Solo per le prove (`ADSK_FAKE_SCREEN=1920x1080`): al posto dello schermo una scena in
/// movimento continuo come in un gioco, uguale a ogni prova e senza toccare lo schermo vero.
/// Sfondo con dettagli fini che scorre (lo stimatore di movimento ha da fare), oggetti che si
/// muovono e un contatore che cambia.
fn fake_screen(s: &Shared, latest: &Latest, (w, h): (usize, usize)) {
    use rayon::prelude::*;
    s.send(&Msg::Monitors { list: vec![Monitor { width: w as u32, height: h as u32 }], current: 0 });
    let start = Instant::now();
    while s.alive.load(Ordering::SeqCst) {
        let begin = Instant::now();
        let t = start.elapsed().as_secs_f32();
        let mut data = latest.spare.lock().unwrap().pop().unwrap_or_default();
        data.resize(w * h * 4, 0);
        let scroll = (t * 180.0) as usize;
        data.par_chunks_exact_mut(w * 4).enumerate().for_each(|(y, line)| {
            for (x, px) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let sx = x + scroll;
                // Erba/terreno: rumore fisso che scorre, più ampie ondulazioni di colore
                let n = ((sx.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663)) >> 7) as u8 & 0x3F;
                let wave = ((sx as f32 * 0.01).sin() * 40.0 + (y as f32 * 0.013).cos() * 30.0) as i32;
                let g = (110 + wave + n as i32).clamp(0, 255) as u8;
                let r = (60 + wave / 2 + (n / 2) as i32).clamp(0, 255) as u8;
                let b = (40 + (y * 120 / h) as i32).clamp(0, 255) as u8;
                *px = [b, g, r, 255];
            }
        });
        // Oggetti in movimento
        for i in 0..10 {
            let a = t * (0.7 + i as f32 * 0.11) + i as f32;
            let (cx, cy) = (w as f32 * (0.5 + 0.38 * a.cos()), h as f32 * (0.5 + 0.35 * (a * 1.3).sin()));
            let radius = (h / 18) as f32;
            let color = [(i * 40 % 255) as u8, (200 - i * 15) as u8, (60 + i * 19) as u8, 255];
            let (y0, y1) = ((cy - radius).max(0.0) as usize, ((cy + radius) as usize).min(h));
            let (x0, x1) = ((cx - radius).max(0.0) as usize, ((cx + radius) as usize).min(w));
            for y in y0..y1 {
                for x in x0..x1 {
                    if (x as f32 - cx).powi(2) + (y as f32 - cy).powi(2) < radius * radius {
                        data[(y * w + x) * 4..][..4].copy_from_slice(&color);
                    }
                }
            }
        }
        let frame = Captured { data, width: w, height: h };
        if let Some(old) = latest.frame.lock().unwrap().replace(frame) {
            latest.spare.lock().unwrap().push(old.data);
        }
        latest.ready.notify_one();
        thread::sleep(FRAME_TIME.saturating_sub(begin.elapsed()));
    }
}

/// Tetto di bitrate (kbit/s) e altezza massima del video per il livello di qualità del viewer.
/// Sotto il tetto decide il controllo del flusso, in base a quello che regge la linea.
fn limits(quality: usize) -> (u32, usize) {
    match quality {
        0..=50 => (4000, 720),
        51..=80 => (10_000, 1080),
        _ => (25_000, 2160),
    }
}

/// Stato della codifica H.264 di una sessione.
#[derive(Default)]
struct Video {
    encoder: Option<Encoder>,
    /// dimensioni della cattura per cui è fatto l'encoder
    source: (usize, usize),
    /// fotogrammi uguali di fila: i primi servono a rendere nitida l'immagine ferma
    still: u32,
    /// fotogrammi inviati nel secondo in corso, da quando, e la media misurata
    count: u32,
    since: Option<Instant>,
    fps: f64,
    /// Tempo "in movimento" del secondo in corso: le pause di schermo fermo non contano, sennò
    /// dopo una pausa gli fps sembrano bassi, il codificatore dà troppi bit a ogni fotogramma e
    /// su una linea lenta la raffica intasa la coda (meno fps, fotogrammi ancora più grossi…)
    active: Duration,
    last_sent: Option<Instant>,
    /// tempo di codifica sommato nel secondo in corso
    encode_time: Duration,
    /// Altezza massima che la CPU regge a 60 fps: scende se la codifica è troppo lenta
    /// (meglio 720p fluido che 1080p a scatti), risale piano se avanza tempo.
    cpu_height: Option<usize>,
    /// secondi di fila con la codifica molto veloce, e troppo lenta
    fast: u32,
    slow: u32,
}

impl Video {
    /// Con più di 20 ms a fotogramma per due secondi di fila i 60 fps sono impossibili: un
    /// gradino di risoluzione in meno (non sotto 540p). Si riprova un gradino sopra quando, in
    /// proporzione ai pixel, anche lì la codifica starebbe sotto 14 ms per 10 secondi di fila.
    fn cpu_limit(&mut self, encode: Duration, native: usize) {
        let Some(e) = self.encoder.as_ref() else { return };
        let (w, h) = e.output();
        let current = w.min(h);
        if self.count < 5 {
            return;
        }
        let above = Flow::step_above(current);
        let ratio = (above as f64 / current.max(1) as f64).powi(2);
        if encode > Duration::from_millis(20) && current > 540 {
            self.fast = 0;
            self.slow += 1;
            if self.slow >= 2 {
                self.slow = 0;
                self.cpu_height = Some(Flow::step_below(current).max(540));
            }
        } else if self.cpu_height.is_some_and(|c| current >= c) && encode.as_secs_f64() * ratio < 0.014 {
            self.slow = 0;
            self.fast += 1;
            if self.fast >= 10 {
                self.fast = 0;
                self.cpu_height = self.cpu_height.map(Flow::step_above).filter(|&h| h < native);
            }
        } else {
            (self.fast, self.slow) = (0, 0);
        }
    }

    /// Codifica e invia un fotogramma se serve. True se ha inviato qualcosa.
    /// Se il codificatore non si può creare spegne H.264 per questa sessione.
    fn send(&mut self, s: &Shared, prev: &mut Vec<u8>, w: usize, h: usize, now: &[u8]) -> bool {
        let force = s.keyframe.swap(false, Ordering::SeqCst);
        if prev.as_slice() == now {
            self.still += 1;
        } else {
            self.still = 0;
            prev.clear();
            prev.extend_from_slice(now);
        }
        // schermo fermo: dopo qualche fotogramma di rifinitura non si manda più nulla
        if self.still > 12 && !force {
            return false;
        }
        let at = Instant::now();
        let since = *self.since.get_or_insert(at);
        // Ogni secondo: fotogrammi al secondo e tempo medio di codifica
        let mut report = None;
        let gap = self.last_sent.map_or(Duration::ZERO, |l| at.duration_since(l));
        self.active += gap.min(Duration::from_millis(100));
        if at.duration_since(since) >= Duration::from_secs(1) {
            // Con troppo poco movimento la misura non è affidabile: resta quella di prima
            if self.active >= Duration::from_millis(250) {
                self.fps = self.count as f64 / self.active.as_secs_f64();
            }
            self.active = Duration::ZERO;
            let encode = self.encode_time / self.count.max(1);
            self.cpu_limit(encode, h.min(w));
            if std::env::var_os("ADSK_FLOW_DEBUG").is_some() {
                report = Some(encode);
            }
            self.encode_time = Duration::ZERO;
            (self.count, self.since) = (0, Some(at));
        }
        let max_height =
            limits(s.quality.load(Ordering::SeqCst)).1.min(self.cpu_height.unwrap_or(usize::MAX));
        let (out, kbps) = {
            let mut flow = s.flow.0.lock().unwrap();
            let out = flow.resolution((w, h), max_height, self.fps, at);
            if let Some(encode) = report {
                eprintln!(
                    "flusso: {:.0} fps, {} kbit/s, {}x{} (max {}), minimo {:?}, in viaggio {}, codifica {:?}",
                    self.fps,
                    flow.kbps(),
                    out.0,
                    out.1,
                    max_height,
                    flow.base().unwrap_or_default(),
                    flow.in_flight(),
                    encode
                );
            }
            (out, flow.kbps())
        };
        if self.source != (w, h) || self.encoder.as_ref().is_none_or(|e| e.output() != out) {
            self.source = (w, h);
            self.encoder = Encoder::scaled(w, h, out.0, out.1, kbps, 60);
            // Con la scheda video la CPU resta al resto (giochi compresi): si sceglie se c'è
            if let Some(e) = self.encoder.as_mut() {
                if let Some(name) = e.prefer_hardware() {
                    if std::env::var_os("ADSK_FLOW_DEBUG").is_some() {
                        eprintln!("codifica con la scheda video: {name}");
                    }
                }
            }
            if self.encoder.is_none() {
                s.h264.store(false, Ordering::SeqCst);
                return false;
            }
        }
        let Some(e) = self.encoder.as_mut() else { return false };
        e.set_bitrate(kbps);
        e.set_fps(self.fps as f32);
        let t = Instant::now();
        let Some((data, key)) = e.encode(now, force) else { return false };
        self.encode_time += t.elapsed();
        let (ow, oh) = e.output();
        self.count += 1;
        // Dall'inizio di questo fotogramma: il tempo di codifica fa parte del ritmo
        self.last_sent = Some(at);
        s.flow.0.lock().unwrap().on_sent(data.len(), Instant::now());
        s.send(&Msg::Video { width: ow as u32, height: oh as u32, key, data });
        true
    }
}

fn watch_clipboard(s: &Shared) {
    // Il contenuto già presente alla connessione non viene inviato
    let mut last = crate::clipboard::get().unwrap_or_default();
    while s.alive.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(500));
        let Some(text) = crate::clipboard::get() else { continue };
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
