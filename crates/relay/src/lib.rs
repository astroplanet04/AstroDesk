//! Relay: mette in contatto host e viewer tramite ID. Vede solo dati già cifrati.

use astro_protocol::{read_line, write_line, IDLE_TIMEOUT};
use rand::Rng;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{self, Write};
use std::net::{IpAddr, Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, sync_channel, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const MAX_CONNECTIONS: usize = 600;
/// Un solo indirizzo non può occupare tutto il relay.
const MAX_PER_IP: usize = 64;
const MAX_IDS: usize = 100_000;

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

struct Relay {
    state: Mutex<State>,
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
        file,
        connections: AtomicUsize::new(0),
        per_ip: Mutex::default(),
    });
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

fn connect(relay: &Relay, mut viewer: TcpStream, id: &str) -> io::Result<()> {
    let sid = format!("{:032x}", rand::thread_rng().gen::<u128>());
    let (tx, rx) = sync_channel(1);
    let online = {
        let mut st = relay.state.lock().unwrap();
        match st.hosts.get(id).map(|h| h.0.clone()) {
            Some(host) => {
                st.pending.insert(sid.clone(), tx);
                host.send(format!("SESSION {sid}")).is_ok()
            }
            None => false,
        }
    };
    let host = if online { rx.recv_timeout(Duration::from_secs(10)).ok() } else { None };
    relay.state.lock().unwrap().pending.remove(&sid);
    let Some(host) = host else {
        return write_line(&mut viewer, "ERR PC non raggiungibile (spento, offline o ID errato)");
    };
    write_line(&mut viewer, "OK")?;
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
