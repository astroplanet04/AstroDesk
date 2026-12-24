//! Relay: mette in contatto host e viewer tramite ID. Vede solo dati già cifrati.

use astro_protocol::{read_line, write_line, IDLE_TIMEOUT};
use rand::Rng;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{self, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, sync_channel, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MAX_CONNECTIONS: usize = 600;
/// Un solo indirizzo non può occupare tutto il relay.
const MAX_PER_IP: usize = 64;
const MAX_IDS: usize = 100_000;
/// Incontri P2P aperti nello stesso momento.
const MAX_MEETINGS: usize = 2_000;
const MEETING_TTL: Duration = Duration::from_secs(30);
/// `PUNCH <sid> <h|v>` ne occupa 40: tutto ciò che è più lungo si scarta.
const MAX_DATAGRAM: usize = 64;

#[derive(Default)]
struct State {
    /// ID -> (canale di notifica, generazione della registrazione)
    hosts: HashMap<String, (Sender<String>, u64)>,
    /// sessioni in attesa che l'host apra la connessione dati
    pending: HashMap<String, SyncSender<TcpStream>>,
    /// ID -> hash del token, per impedire che qualcuno rubi un ID
    owners: HashMap<String, String>,
    generation: u64,
}

/// Incontro P2P: indirizzi pubblici visti finora per host e viewer.
struct Meeting {
    created: Instant,
    seen: [Option<SocketAddr>; 2],
}

struct Relay {
    state: Mutex<State>,
    /// sid -> incontro; esistono solo i sid creati da un CONNECT
    meetings: Mutex<HashMap<String, Meeting>>,
    file: Option<PathBuf>,
    connections: AtomicUsize,
    per_ip: Mutex<HashMap<IpAddr, usize>>,
}

pub fn serve(listener: TcpListener, file: Option<PathBuf>) {
    let mut state = State::default();
    if let Some(text) = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok()) {
        for line in text.lines() {
            if let Some((id, hash)) = line.split_once(' ') {
                state.owners.insert(id.into(), hash.into());
            }
        }
    }
    let relay = Arc::new(Relay {
        state: Mutex::new(state),
        meetings: Mutex::default(),
        file,
        connections: AtomicUsize::new(0),
        per_ip: Mutex::default(),
    });
    // Stesso indirizzo e stessa porta del TCP; senza UDP il relay funziona lo stesso
    match listener.local_addr().and_then(UdpSocket::bind) {
        Ok(socket) => {
            let r = relay.clone();
            thread::spawn(move || rendezvous(&r, &socket));
        }
        Err(e) => eprintln!("UDP non disponibile, niente connessioni P2P: {e}"),
    }
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            thread::sleep(Duration::from_millis(100));
            continue;
        };
        if relay.connections.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
            continue;
        }
        let Ok(ip) = stream.peer_addr().map(|a| a.ip()) else { continue };
        {
            let mut map = relay.per_ip.lock().unwrap();
            let n = map.entry(ip).or_insert(0);
            if *n >= MAX_PER_IP {
                continue;
            }
            *n += 1;
        }
        relay.connections.fetch_add(1, Ordering::SeqCst);
        let r = relay.clone();
        thread::spawn(move || {
            let _ = handle(&r, stream);
            r.connections.fetch_sub(1, Ordering::SeqCst);
            let mut map = r.per_ip.lock().unwrap();
            if let Some(n) = map.get_mut(&ip) {
                *n -= 1;
                if *n == 0 {
                    map.remove(&ip);
                }
            }
        });
    }
}

fn handle(relay: &Relay, mut s: TcpStream) -> io::Result<()> {
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    s.set_write_timeout(Some(Duration::from_secs(20)))?;
    let line = read_line(&mut s)?;
    let parts: Vec<&str> = line.split(' ').collect();
    match parts.as_slice() {
        ["HOST", id, token] => host(relay, s, id, token),
        ["CONNECT", id] => connect(relay, s, id),
        ["ACCEPT", sid] => {
            let tx = relay.state.lock().unwrap().pending.remove(*sid);
            if let Some(tx) = tx {
                let _ = tx.send(s);
            }
            Ok(())
        }
        _ => write_line(&mut s, "ERR comando"),
    }
}

/// Presenta host e viewer via UDP, così possono collegarsi direttamente.
fn rendezvous(relay: &Relay, socket: &UdpSocket) {
    // Su Windows un datagramma più grande del buffer è un errore: qui ci sta sempre
    let mut buf = vec![0u8; 65_536];
    loop {
        match socket.recv_from(&mut buf) {
            Ok((n, from)) => {
                for (to, peer) in relay.punch(&buf[..n], from, Instant::now()) {
                    let _ = socket.send_to(format!("PEER {peer}").as_bytes(), to);
                }
            }
            // Windows segnala così un invio precedente verso una porta chiusa
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
}

impl Relay {
    fn open_meeting(&self, sid: &str, now: Instant) {
        let mut meetings = self.meetings.lock().unwrap();
        meetings.retain(|_, m| now.duration_since(m.created) < MEETING_TTL);
        if meetings.len() < MAX_MEETINGS {
            meetings.insert(sid.into(), Meeting { created: now, seen: [None; 2] });
        }
    }

    /// Gestisce un datagramma. Ritorna le risposte: (destinatario, indirizzo dell'altro lato).
    fn punch(&self, data: &[u8], from: SocketAddr, now: Instant) -> Vec<(SocketAddr, SocketAddr)> {
        if data.len() > MAX_DATAGRAM {
            return Vec::new();
        }
        let Ok(text) = std::str::from_utf8(data) else { return Vec::new() };
        let parts: Vec<&str> = text.trim_end().split(' ').collect();
        let (sid, me) = match parts.as_slice() {
            ["PUNCH", sid, "h"] => (*sid, 0),
            ["PUNCH", sid, "v"] => (*sid, 1),
            _ => return Vec::new(),
        };
        let mut meetings = self.meetings.lock().unwrap();
        let Some(m) = meetings.get_mut(sid).filter(|m| now.duration_since(m.created) < MEETING_TTL) else {
            return Vec::new();
        };
        let news = m.seen[me].replace(from) != Some(from);
        let Some(other) = m.seen[1 - me] else { return Vec::new() };
        // Un relay in ascolto su [::] vede gli IPv4 come ::ffff:a.b.c.d
        let public = |a: SocketAddr| SocketAddr::new(a.ip().to_canonical(), a.port());
        // Chi ripete il PUNCH ha perso la risposta; l'altro lato va avvisato solo se c'è una novità
        let mut replies = vec![(from, public(other))];
        if news {
            replies.push((other, public(from)));
        }
        replies
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 9 && id.bytes().all(|b| b.is_ascii_digit())
}

fn host(relay: &Relay, mut s: TcpStream, id: &str, token: &str) -> io::Result<()> {
    if !valid_id(id) {
        return write_line(&mut s, "ERR id");
    }
    let hash: String = Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let (tx, rx) = channel::<String>();
    let registered = {
        let mut st = relay.state.lock().unwrap();
        match st.owners.get(id) {
            Some(h) if *h != hash => None,
            None if st.owners.len() >= MAX_IDS => None,
            known => {
                if known.is_none() {
                    st.owners.insert(id.into(), hash.clone());
                    if let Some(f) = &relay.file {
                        let file = std::fs::OpenOptions::new().create(true).append(true).open(f);
                        if let Ok(mut file) = file {
                            let _ = writeln!(file, "{id} {hash}");
                        }
                    }
                }
                st.generation += 1;
                let generation = st.generation;
                st.hosts.insert(id.into(), (tx, generation));
                Some(generation)
            }
        }
    };
    let Some(generation) = registered else {
        return write_line(&mut s, "ERR occupato");
    };
    write_line(&mut s, "OK")?;
    // Invia le richieste di sessione e un PING periodico
    loop {
        let line = match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(l) => l,
            Err(RecvTimeoutError::Timeout) => "PING".into(),
            Err(RecvTimeoutError::Disconnected) => break, // sostituito da una nuova registrazione
        };
        if write_line(&mut s, &line).is_err() {
            break;
        }
    }
    let mut st = relay.state.lock().unwrap();
    if st.hosts.get(id).is_some_and(|h| h.1 == generation) {
        st.hosts.remove(id);
    }
    Ok(())
}

fn connect(relay: &Relay, viewer: TcpStream, id: &str) -> io::Result<()> {
    let sid = format!("{:032x}", rand::thread_rng().gen::<u128>());
    relay.open_meeting(&sid, Instant::now());
    let result = join(relay, viewer, id, &sid);
    relay.meetings.lock().unwrap().remove(&sid);
    result
}

fn join(relay: &Relay, mut viewer: TcpStream, id: &str, sid: &str) -> io::Result<()> {
    let (tx, rx) = sync_channel(1);
    let online = {
        let mut st = relay.state.lock().unwrap();
        match st.hosts.get(id).map(|h| h.0.clone()) {
            Some(host) => {
                st.pending.insert(sid.into(), tx);
                host.send(format!("SESSION {sid}")).is_ok()
            }
            None => false,
        }
    };
    let host = if online { rx.recv_timeout(Duration::from_secs(10)).ok() } else { None };
    relay.state.lock().unwrap().pending.remove(sid);
    let Some(host) = host else {
        return write_line(&mut viewer, "ERR PC non raggiungibile (spento, offline o ID errato)");
    };
    // Il sid serve anche al viewer, per l'incontro P2P via UDP
    write_line(&mut viewer, &format!("OK {sid}"))?;
    pipe(viewer, host)
}

fn pipe(a: TcpStream, b: TcpStream) -> io::Result<()> {
    for s in [&a, &b] {
        s.set_read_timeout(Some(IDLE_TIMEOUT * 2))?;
    }
    let (mut a2, mut b2) = (a.try_clone()?, b.try_clone()?);
    let (mut a, mut b) = (a, b);
    let back = thread::spawn(move || {
        let _ = io::copy(&mut b2, &mut a2);
        let _ = a2.shutdown(Shutdown::Both);
        let _ = b2.shutdown(Shutdown::Both);
    });
    let _ = io::copy(&mut a, &mut b);
    let _ = a.shutdown(Shutdown::Both);
    let _ = b.shutdown(Shutdown::Both);
    let _ = back.join();
    Ok(())
}

#[cfg(test)]
mod tests;
