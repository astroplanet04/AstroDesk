//! Lato controllato: registrazione al relay, ascolto diretto e sessione.

use crate::capture::{self, Grabber};
use crate::config::{new_id, new_password, Config};
use crate::input::Injector;
use crate::transfer::{list_dir, send_file, Receiver};
use astro_protocol::*;
use std::io;
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
    /// Sessione attiva: descrizione e socket per poterla chiudere
    session: Mutex<Option<(String, TcpStream, Instant)>>,
    failures: Mutex<(u32, Instant)>,
    handshakes: AtomicUsize,
    relay_control: Mutex<Option<TcpStream>>,
    pub download_dir: PathBuf,
    /// Richiama l'interfaccia quando cambia qualcosa
    pub on_change: Box<dyn Fn() + Send + Sync>,
}

/// Aggiunge la porta predefinita se manca.
pub fn with_port(addr: &str, port: u16) -> String {
    let addr = addr.trim();
    if addr.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) {
        addr.to_string()
    } else {
        format!("{addr}:{port}")
    }
}

pub fn dial(addr: &str) -> io::Result<TcpStream> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, "indirizzo non trovato");
    for a in addr.to_socket_addrs()? {
        match TcpStream::connect_timeout(&a, Duration::from_secs(8)) {
            Ok(s) => return Ok(s),
            Err(e) => last = e,
        }
    }
    Err(last)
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
            session: Mutex::new(None),
            failures: Mutex::new((0, Instant::now())),
            handshakes: AtomicUsize::new(0),
            relay_control: Mutex::new(None),
            download_dir,
            on_change,
        })
    }

    pub fn start(self: &Arc<Self>) {
        let me = self.clone();
        thread::spawn(move || me.relay_loop());
        let me = self.clone();
        thread::spawn(move || me.direct_loop());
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
            if !direct {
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
            if cfg.relay.trim().is_empty() {
                self.set_relay_status("Relay non configurato", false);
            } else if let Err(e) = self.relay_once(&cfg) {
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
                    if write_line(&mut data, &format!("ACCEPT {sid}")).is_ok() {
                        me.incoming(data, "relay".into());
                    }
                });
            }
        }
    }

    /// Autentica una connessione in arrivo e avvia la sessione.
    fn incoming(self: Arc<Self>, stream: TcpStream, who: String) {
        if self.session.lock().unwrap().is_some() {
            return refuse(stream, 2);
        }
        if self.handshakes.fetch_add(1, Ordering::SeqCst) >= 4 {
            self.handshakes.fetch_sub(1, Ordering::SeqCst);
            return;
        }
        let result = self.authenticate(stream, &who);
        self.handshakes.fetch_sub(1, Ordering::SeqCst);
        if let Some((writer, reader)) = result {
            run_session(&self, writer, reader);
            *self.session.lock().unwrap() = None;
            // Nuova password temporanea dopo ogni sessione
            *self.temp_password.lock().unwrap() = new_password();
            (self.on_change)();
        }
    }

    fn authenticate(&self, stream: TcpStream, who: &str) -> Option<(SecureWriter, SecureReader)> {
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
        let socket = stream.try_clone().ok()?;
        let _ = stream.set_nodelay(true);
        let (w, r, _slot) = handshake_host(stream, &passwords).ok()?;
        let channel = (w, r);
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
        self.session.lock().unwrap().as_ref().map(|s| (s.0.clone(), s.2.elapsed()))
    }

    /// Pulsante "Disconnetti" dell'host.
    pub fn kick(&self) {
        if let Some((_, s, _)) = self.session.lock().unwrap().as_ref() {
            let _ = s.shutdown(Shutdown::Both);
        }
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
    });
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
    while shared.alive.load(Ordering::SeqCst) {
        let Ok(msg) = reader.recv() else { break };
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
            Msg::MouseMove { .. } | Msg::MouseButton { .. } | Msg::Wheel { .. } | Msg::Key { .. }
                if !can_input => {}
            Msg::Clipboard(_) if !can_clipboard => {}
            Msg::FileStart { .. } | Msg::GetFile(_) if !can_files => {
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
                if let Some(path) = files.end() {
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
            _ => {}
        }
    }
    drop(files);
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
    while s.alive.load(Ordering::SeqCst) {
        let start = Instant::now();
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
            let list = list.iter().map(|a| Monitor { width: a.w as u32, height: a.h as u32 }).collect();
            s.send(&Msg::Monitors { list, current: index });
        }
        match grabber.as_mut().and_then(|g| g.grab()) {
            Some(shot) => {
                blocked = false;
                // La dimensione viene dalla cattura: su Mac Retina sono più pixel dell'area
                let (w, h, now) = (shot.width, shot.height, shot.data);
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
