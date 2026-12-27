//! Lato di chi controlla: connessione, ricezione video, invio comandi e file.

use crate::net::{dial, my_hello, with_port};
use crate::transfer::{send_file, send_folder, Receiver};
use crate::{p2p, wan};
use astro_protocol::*;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Pezzo di schermo già convertito, pronto da copiare nella texture in (x, y).
pub struct Patch {
    pub x: usize,
    pub y: usize,
    pub image: eframe::egui::ColorImage,
}

pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub patches: Vec<Patch>,
}

impl Frame {
    /// Copre tutto lo schermo da solo (H.264): rende inutili quelli arrivati prima.
    pub fn is_full(&self) -> bool {
        self.patches.iter().any(|p| p.image.size == [self.width, self.height])
    }
}

pub enum Event {
    Frame(Frame),
    Monitors(Vec<Monitor>, usize),
    Notice(String),
    Permissions {
        input: bool,
        files: bool,
    },
    Dir(String, Result<Vec<Entry>, String>),
    /// l'utente del PC remoto deve accettare
    Waiting,
    Accepted,
    Hello(Hello),
    Chat(String),
    /// il PC remoto dà l'accesso sempre attivo: chiave da conservare come password
    Trusted(String),
    /// risultati della ricerca `id`; true quando è finita
    Found(u32, Vec<Hit>, bool),
    Closed(String),
}

#[derive(Default, Clone, Copy)]
pub struct Stats {
    pub fps: u32,
    pub kbit: u64,
    pub ping_ms: u64,
}

pub struct Session {
    writer: Arc<Mutex<SecureWriter>>,
    queue: Sender<Msg>,
    pub events: Arc<Mutex<Vec<Event>>>,
    alive: Arc<AtomicBool>,
    uploads: Sender<PathBuf>,
    /// stato dell'ultimo trasferimento
    pub progress: Arc<Mutex<String>>,
    pub stats: Arc<Mutex<Stats>>,
    /// "TCP" o "P2P"
    pub link: &'static str,
    /// audio del PC remoto acceso
    sound: Arc<AtomicBool>,
    /// premuto Ctrl+Alt+Maiusc+M: cattura o libera il mouse (modalità gioco)
    pub hotkey: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

/// Ctrl+Alt+Maiusc+M, come in Moonlight: cattura o libera il mouse senza toccare la barra,
/// che con il puntatore catturato non si raggiunge. Il tasto M non arriva al PC remoto.
#[derive(Default)]
pub struct Hotkey {
    held: std::collections::HashSet<u16>,
    swallowed: bool,
}

impl Hotkey {
    const M: u16 = 0x32;

    /// True se il tasto va trattenuto; `hit` diventa true alla pressione della combinazione.
    pub fn feed(&mut self, scan: u16, down: bool, hit: &mut bool) -> bool {
        if down {
            self.held.insert(scan);
        } else {
            self.held.remove(&scan);
        }
        if scan != Self::M {
            return false;
        }
        let combo = self.held.contains(&0x1D)
            && self.held.contains(&0x38)
            && (self.held.contains(&0x2A) || self.held.contains(&0x36));
        if down && combo {
            *hit = !self.swallowed;
            self.swallowed = true;
            return true;
        }
        if !down && self.swallowed {
            self.swallowed = false;
            return true;
        }
        false
    }
}

/// Un ID è composto da 9 cifre (spazi ammessi); il resto è un indirizzo IP o un nome.
pub fn parse_id(target: &str) -> Option<String> {
    let digits: String = target.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    (digits.len() == 9 && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
}

fn open(target: &str, password: &str, relay: &str) -> io::Result<(SecureWriter, SecureReader)> {
    let password = password.trim();
    if let Some(invite) = wan::parse_invite(target) {
        return handshake_viewer(wan::dial_invite(&invite, wan::INVITE_TIMEOUT)?, password);
    }
    if wan::is_invite(target) {
        return Err(io::Error::other("Codice di invito non valido: copialo di nuovo per intero"));
    }
    let Some(id) = parse_id(target) else {
        let stream = dial(&with_port(target, DIRECT_PORT))?;
        let _ = stream.set_nodelay(true);
        return handshake_viewer(stream, password);
    };
    // Relay facoltativo: se c'è si prova per primo, se non trova il PC si passa alla rete P2P
    let mut relay_error = None;
    if !relay.trim().is_empty() {
        match via_relay(&id, relay) {
            Ok(Link::Relay(s)) => return handshake_viewer(s, password),
            Ok(Link::Direct(s)) => return handshake_viewer(s, password),
            Err(e) => relay_error = Some(e),
        }
    }
    match wan::dial_id(&id, wan::DIAL_TIMEOUT) {
        Ok(direct) => handshake_viewer(direct, password),
        Err(e) => Err(match relay_error {
            Some(r) => io::Error::other(format!("{e} (relay: {r})")),
            None => e,
        }),
    }
}

enum Link {
    Relay(std::net::TcpStream),
    Direct(p2p::P2pStream),
}

/// Unione tramite relay, con il tentativo di passare alla via diretta. Si ferma prima dell'handshake.
fn via_relay(id: &str, relay: &str) -> io::Result<Link> {
    let mut s = dial(&with_port(relay, RELAY_PORT))?;
    s.set_read_timeout(Some(Duration::from_secs(15)))?;
    write_line(&mut s, &format!("CONNECT {id}"))?;
    let reply = read_line(&mut s)?;
    // "OK" oppure "OK <sid>" (il sid serve al collegamento diretto p2p)
    if reply != "OK" && !reply.starts_with("OK ") {
        return Err(io::Error::other(reply.trim_start_matches("ERR ").to_string()));
    }
    let _ = s.set_nodelay(true);
    // Relay nuovo: prova la via diretta, altrimenti si resta sul relay
    if let Some(sid) = reply.strip_prefix("OK ") {
        if let Some(direct) = p2p::upgrade(&s, Some(sid), p2p::Role::Viewer, p2p::PUNCH_TIMEOUT)? {
            return Ok(Link::Direct(direct));
        }
    }
    Ok(Link::Relay(s))
}

fn decode(tile: &Tile, width: usize, height: usize) -> Option<Patch> {
    let (x, y, w, h) = (tile.x as usize, tile.y as usize, tile.w as usize, tile.h as usize);
    // Il pezzo deve stare dentro lo schermo dichiarato
    if w == 0 || h == 0 || w > 4096 || h > 4096 || x + w > width || y + h > height {
        return None;
    }
    let mut d = zune_jpeg::JpegDecoder::new(&tile.jpeg);
    d.decode_headers().ok()?;
    if d.dimensions()? != (w, h) {
        return None;
    }
    let rgb = d.decode().ok()?;
    (rgb.len() == w * h * 3).then(|| Patch { x, y, image: eframe::egui::ColorImage::from_rgb([w, h], &rgb) })
}

impl Session {
    pub fn connect(
        target: &str,
        password: &str,
        relay: &str,
        download_dir: PathBuf,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let (writer, mut reader) = open(target, password, relay)?;
        let link = writer.kind();
        let sound = Arc::new(AtomicBool::new(false));
        let writer = Arc::new(Mutex::new(writer));
        let events = Arc::new(Mutex::new(Vec::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let clipboard = Arc::new(Mutex::new(String::new()));
        let progress = Arc::new(Mutex::new(String::new()));
        let stats = Arc::new(Mutex::new(Stats::default()));
        let started = Instant::now();
        let (queue, rx) = channel::<Msg>();
        let _ = queue.send(Msg::Hello(my_hello()));

        // Invio: coda separata così l'interfaccia non si blocca mai
        let w = writer.clone();
        thread::spawn(move || {
            let mut last_ping = Instant::now() - Duration::from_secs(5);
            loop {
                if last_ping.elapsed() >= Duration::from_secs(2) {
                    last_ping = Instant::now();
                    let ping = Msg::Ping(started.elapsed().as_millis() as u64 + 1);
                    if w.lock().unwrap().send(&ping).is_err() {
                        break;
                    }
                }
                let msg = match rx.recv_timeout(Duration::from_secs(2).saturating_sub(last_ping.elapsed())) {
                    Ok(m) => m,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                if w.lock().unwrap().send(&msg).is_err() {
                    break;
                }
            }
        });

        // Ricezione e decodifica
        let (ev, al, cl) = (events.clone(), alive.clone(), clipboard.clone());
        let (pr, st) = (progress.clone(), stats.clone());
        let (q, snd, wk) = (queue.clone(), sound.clone(), wake.clone());
        thread::spawn(move || {
            let wake = wk;
            let mut files = Receiver::new(download_dir);
            let mut video: Option<crate::video::Decoder> = None;
            let mut player: Option<crate::audio::Player> = None;
            let mut asked_key = Instant::now() - Duration::from_secs(5);
            let (mut window, mut frames, mut bytes) = (Instant::now(), 0u32, 0u64);
            let reason = loop {
                let msg = match reader.recv() {
                    Ok(m) => m,
                    Err(_) => break "Connessione chiusa".to_string(),
                };
                let secs = window.elapsed().as_secs_f64();
                if secs >= 1.0 {
                    let mut s = st.lock().unwrap();
                    s.fps = (frames as f64 / secs).round() as u32;
                    s.kbit = ((reader.bytes - bytes) as f64 * 8.0 / 1000.0 / secs) as u64;
                    (window, frames, bytes) = (Instant::now(), 0, reader.bytes);
                }
                let event = match msg {
                    Msg::Frame { width, height, tiles } => {
                        frames += 1;
                        let (width, height) = (width as usize, height as usize);
                        if width == 0 || height == 0 || width > 16384 || height > 16384 {
                            break "Dati video non validi".to_string();
                        }
                        let patches = tiles.iter().filter_map(|t| decode(t, width, height)).collect();
                        // Conferma appena decodificato: l'host misura così la rete, non lo schermo
                        let _ = q.send(Msg::FrameAck);
                        Event::Frame(Frame { width, height, patches })
                    }
                    Msg::Video { width, height, key, data } => {
                        frames += 1;
                        if width == 0 || height == 0 || width > 16384 || height > 16384 {
                            break "Dati video non validi".to_string();
                        }
                        if key || video.is_none() {
                            video = video.or_else(crate::video::Decoder::new);
                        }
                        let decoded = video.as_mut().and_then(|d| d.decode(&data));
                        // Confermato subito, anche se non si decodifica: l'host regola il flusso
                        // sul tempo di andata e ritorno, e il disegno non deve rallentarlo
                        let _ = q.send(Msg::FrameAck);
                        match decoded {
                            Some((w, h, pixels)) if pixels.len() == w * h => Event::Frame(Frame {
                                width: w,
                                height: h,
                                patches: vec![Patch {
                                    x: 0,
                                    y: 0,
                                    image: eframe::egui::ColorImage { size: [w, h], pixels },
                                }],
                            }),
                            _ => {
                                // perso il filo: chiede un keyframe, al massimo uno al secondo
                                if asked_key.elapsed() > Duration::from_secs(1) {
                                    asked_key = Instant::now();
                                    let _ = q.send(Msg::RequestKeyframe);
                                }
                                continue;
                            }
                        }
                    }
                    Msg::Audio { rate, channels, data } => {
                        if snd.load(Ordering::SeqCst) {
                            if player.is_none() {
                                player = crate::audio::Player::new();
                            }
                            if let Some(p) = &player {
                                p.push(rate, channels, &data);
                            }
                        } else {
                            player = None;
                        }
                        continue;
                    }
                    Msg::Monitors { list, current } => Event::Monitors(list, current),
                    Msg::Notice(t) => Event::Notice(t),
                    Msg::Permissions { input, files, .. } => Event::Permissions { input, files },
                    Msg::Dir { path, entries } => Event::Dir(path, entries),
                    Msg::Waiting => Event::Waiting,
                    Msg::Accepted => Event::Accepted,
                    Msg::Hello(h) => Event::Hello(h),
                    Msg::Chat(t) => Event::Chat(t.chars().take(4000).collect()),
                    Msg::Trusted(token) if astro_protocol::parse_trust(&token).is_some() => {
                        Event::Trusted(token)
                    }
                    Msg::Found { id, hits, done } => Event::Found(id, hits, done),
                    Msg::FileInFolder { path, size } => match files.start_in_folder(&path, size) {
                        Ok(()) => continue,
                        Err(e) => Event::Notice(format!("Impossibile salvare {path}: {e}")),
                    },
                    Msg::Pong(sent) => {
                        let now = started.elapsed().as_millis() as u64 + 1;
                        st.lock().unwrap().ping_ms = now.saturating_sub(sent);
                        continue;
                    }
                    Msg::FileStart { name, size } => match files.start(&name, size) {
                        Ok(()) => continue,
                        Err(e) => Event::Notice(format!("Impossibile salvare il file: {e}")),
                    },
                    Msg::FileChunk(data) => match files.chunk(&data) {
                        Ok(Some((name, pct))) => {
                            *pr.lock().unwrap() = format!("Download {name}: {pct}%");
                            continue;
                        }
                        Ok(None) => continue,
                        Err(e) => Event::Notice(format!("Download fallito: {e}")),
                    },
                    Msg::FileEnd => match files.end().filter(|_| !files.last_in_folder) {
                        Some(path) => Event::Notice(format!("Scaricato in {}", path.display())),
                        None => continue,
                    },
                    Msg::Clipboard(t) => {
                        // Senza gli appunti di sistema (Android) il testo si ferma qui
                        *cl.lock().unwrap() = t.clone();
                        #[cfg(feature = "desktop")]
                        crate::clipboard::set(t);
                        continue;
                    }
                    _ => continue,
                };
                ev.lock().unwrap().push(event);
                wake();
            };
            al.store(false, Ordering::SeqCst);
            ev.lock().unwrap().push(Event::Closed(reason));
            wake();
        });

        // Appunti locali -> remoto
        #[cfg(feature = "desktop")]
        let (al, cl, q) = (alive.clone(), clipboard.clone(), queue.clone());
        #[cfg(feature = "desktop")]
        thread::spawn(move || {
            let mut last = crate::clipboard::get().unwrap_or_default();
            while al.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(500));
                let Some(text) = crate::clipboard::get() else { continue };
                if text == last {
                    continue;
                }
                last = text.clone();
                let received = cl.lock().unwrap().clone();
                if text != received && text.len() <= 1_000_000 {
                    let _ = q.send(Msg::Clipboard(text));
                }
            }
        });

        // Invio dei file, uno dopo l'altro
        let (uploads, paths) = channel::<PathBuf>();
        let (w, al, pr) = (writer.clone(), alive.clone(), progress.clone());
        thread::spawn(move || {
            for path in paths {
                if path.is_dir() {
                    let result = send_folder(&w, &path, &al, |name, i, n| {
                        *pr.lock().unwrap() = format!("Invio {name} ({i}/{n})");
                    });
                    *pr.lock().unwrap() = match result {
                        Ok((name, n)) => format!("Inviata la cartella {name} ({n} file)"),
                        Err(e) => format!("Invio fallito: {e}"),
                    };
                    continue;
                }
                let result = send_file(&w, &path, &al, |name, pct| {
                    *pr.lock().unwrap() = format!("Invio {name}: {pct}%");
                });
                *pr.lock().unwrap() = match result {
                    Ok(name) => format!("Inviato: {name}"),
                    Err(e) => format!("Invio fallito: {e}"),
                };
            }
        });

        let hotkey = Arc::new(AtomicBool::new(false));
        Ok(Self { writer, queue, events, alive, uploads, progress, stats, link, sound, hotkey, wake })
    }

    /// Accende o spegne l'audio del PC remoto.
    pub fn set_audio(&self, on: bool) {
        self.sound.store(on, Ordering::SeqCst);
        self.send(Msg::AudioEnable(on));
    }

    pub fn audio_on(&self) -> bool {
        self.sound.load(Ordering::SeqCst)
    }

    pub fn send(&self, msg: Msg) {
        let _ = self.queue.send(msg);
    }

    /// Canale su cui l'hook scrive i tasti: un thread li spedisce subito.
    pub fn key_sender(&self) -> Sender<(u16, bool, bool)> {
        let (tx, rx) = channel::<(u16, bool, bool)>();
        let (queue, hotkey, wake) = (self.queue.clone(), self.hotkey.clone(), self.wake.clone());
        thread::spawn(move || {
            let mut combo = Hotkey::default();
            for (scan, extended, down) in rx {
                let mut hit = false;
                if combo.feed(scan, down, &mut hit) {
                    if hit {
                        hotkey.store(true, Ordering::SeqCst);
                        wake();
                    }
                    continue;
                }
                if queue.send(Msg::Key { scan, extended, down }).is_err() {
                    break;
                }
            }
        });
        tx
    }

    /// Mette in coda un file per il PC remoto (finisce in Download\AstroDesk).
    pub fn send_file(&self, path: PathBuf) {
        let _ = self.uploads.send(path);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        // Chiude il socket senza aspettare chi sta scrivendo
        if let Ok(w) = self.writer.try_lock() {
            w.close();
        } else {
            let w = self.writer.clone();
            thread::spawn(move || w.lock().unwrap().close());
        }
    }
}
