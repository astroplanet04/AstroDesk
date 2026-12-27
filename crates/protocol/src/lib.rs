//! Messaggi, canale cifrato end-to-end e piccole funzioni per il relay.

use chacha20poly1305::{aead::Aead, ChaCha20Poly1305, Key, KeyInit, Nonce};
use hkdf::Hkdf;
use rand::{rngs::OsRng, Rng};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::Duration;

pub const RELAY_PORT: u16 = 21117;
pub const DIRECT_PORT: u16 = 21118;
const MAGIC: &[u8; 5] = b"ADSK3";
/// Inizio dell'handshake di un dispositivo fidato: segue il suo identificativo (8 byte).
/// Un host che non lo conosce risponde "versione diversa", come per ogni altro "ADSK…".
const TRUST_MAGIC: &[u8; 5] = b"ADSKT";
/// Le password che iniziano così sono chiavi di un dispositivo fidato: "~t1:<id esadecimale>:<chiave>".
pub const TRUST_PREFIX: &str = "~t1:";
const MAX_PACKET: usize = 32 * 1024 * 1024;
/// Se non arriva niente per questo tempo la connessione è considerata morta.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(25);

/// Collegamento affidabile su cui viaggia il canale cifrato: TCP, oppure QUIC diretto (p2p).
pub trait Stream: Read + Write + Send {
    fn try_clone_box(&self) -> io::Result<Box<dyn Stream>>;
    /// Chiude in entrambe le direzioni; sblocca chi sta leggendo.
    fn shutdown(&self);
    fn set_timeouts(&self, read: Option<Duration>, write: Option<Duration>) -> io::Result<()>;
    /// Descrizione per l'interfaccia, es. "TCP" o "P2P"
    fn kind(&self) -> &'static str {
        "TCP"
    }
}

impl Stream for TcpStream {
    fn try_clone_box(&self) -> io::Result<Box<dyn Stream>> {
        Ok(Box::new(self.try_clone()?))
    }
    fn shutdown(&self) {
        let _ = TcpStream::shutdown(self, Shutdown::Both);
    }
    fn set_timeouts(&self, read: Option<Duration>, write: Option<Duration>) -> io::Result<()> {
        self.set_read_timeout(read)?;
        self.set_write_timeout(write)
    }
}

/// Informazioni scambiate all'inizio della sessione.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Hello {
    /// nome del computer
    pub name: String,
    /// "windows", "macos", "linux", "android"
    pub os: String,
    pub version: String,
    /// codec video supportati in ordine di preferenza, es. ["h264", "jpeg"]
    pub codecs: Vec<String>,
    pub audio: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Monitor {
    pub width: u32,
    pub height: u32,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Tile {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub jpeg: Vec<u8>,
}

/// Voce di una cartella remota.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
}

#[derive(Serialize, Deserialize, Debug)]
pub enum Msg {
    // host -> chi controlla
    Monitors {
        list: Vec<Monitor>,
        current: usize,
    },
    Frame {
        width: u32,
        height: u32,
        tiles: Vec<Tile>,
    },
    Notice(String),
    /// l'host aspetta che il suo utente accetti la connessione
    Waiting,
    /// l'utente dell'host ha accettato: la sessione parte
    Accepted,
    /// fotogramma H.264 (Annex B); `key` = fotogramma completo
    Video {
        width: u32,
        height: u32,
        key: bool,
        data: Vec<u8>,
    },
    /// audio del PC remoto: blocco IMA ADPCM
    Audio {
        rate: u32,
        channels: u8,
        data: Vec<u8>,
    },
    /// cosa permette l'host in questa sessione
    Permissions {
        input: bool,
        clipboard: bool,
        files: bool,
    },
    /// risposta a ListDir
    Dir {
        path: String,
        entries: Result<Vec<Entry>, String>,
    },
    // chi controlla -> host (coordinate 0..=65535 sul monitor scelto)
    MouseMove {
        x: u16,
        y: u16,
    },
    MouseButton {
        button: u8,
        down: bool,
        x: u16,
        y: u16,
    },
    Wheel {
        dx: i32,
        dy: i32,
    },
    Key {
        scan: u16,
        extended: bool,
        down: bool,
    },
    ReleaseAll,
    SelectMonitor(usize),
    Quality(u8),
    FrameAck,
    /// codec video scelto da chi guarda ("h264" o "jpeg")
    Codec(String),
    RequestKeyframe,
    /// attiva o spegne l'audio del PC remoto
    AudioEnable(bool),
    /// Ctrl+Alt+Canc (serve il servizio di Windows)
    SecureAttention,
    /// scarica una cartella intera
    GetFolder(String),
    /// percorso vuoto = elenco dei dischi
    ListDir(String),
    GetFile(String),
    // in entrambe le direzioni
    FileStart {
        name: String,
        size: u64,
    },
    FileChunk(Vec<u8>),
    FileEnd,
    /// file dentro una cartella: `path` relativo, separato da "/"
    FileInFolder {
        path: String,
        size: u64,
    },
    Hello(Hello),
    Chat(String),
    Clipboard(String),
    /// il numero torna uguale nel Pong, per misurare la latenza
    Ping(u64),
    Pong(u64),
    // Da qui in poi solo verso host che hanno "game1" tra i codec del loro Hello:
    // le versioni precedenti chiuderebbero la connessione con un messaggio sconosciuto.
    /// movimento relativo del mouse, per i giochi con il puntatore catturato
    MouseRelative {
        dx: i16,
        dy: i16,
    },
    /// tasto del mouse senza spostare il puntatore (puntatore catturato)
    Click {
        button: u8,
        down: bool,
    },
    /// host -> chi controlla, solo se il suo Hello ha `TRUST_CAPS`: chiave con cui questo
    /// dispositivo potrà ricollegarsi quando vuole, senza conferma (vedi `TRUST_PREFIX`)
    Trusted(String),
    /// chi controlla -> host, solo se il suo Hello ha `SEARCH_CAPS`: cerca per nome sotto
    /// `root` (vuoto = tutti i dischi). Una ricerca nuova, o con `query` vuota, ferma la precedente
    Search {
        id: u32,
        root: String,
        query: String,
    },
    /// host -> chi controlla: risultati trovati finora per la ricerca `id`
    Found {
        id: u32,
        hits: Vec<Hit>,
        done: bool,
    },
}

/// Un file o una cartella trovati dalla ricerca: percorso completo sul PC remoto.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Hit {
    pub path: String,
    pub dir: bool,
    pub size: u64,
}

/// Capacità nel campo `codecs` dell'Hello: l'host capisce `MouseRelative` e `Click`.
pub const GAME_CAPS: &str = "game1";
/// Chi controlla sa conservare la chiave di `Msg::Trusted`.
pub const TRUST_CAPS: &str = "trust1";
/// L'host sa cercare i file (`Msg::Search`).
pub const SEARCH_CAPS: &str = "search1";
/// Risultati al massimo per una ricerca.
pub const SEARCH_LIMIT: usize = 10_000;

/// Chiave completa di un dispositivo fidato, da conservare come password.
pub fn trust_token(id: &str, key: &str) -> String {
    format!("{TRUST_PREFIX}{id}:{key}")
}

/// Identificativo (16 cifre esadecimali = 8 byte) e chiave, se `password` è una chiave fidata.
pub fn parse_trust(password: &str) -> Option<([u8; 8], &str)> {
    let rest = password.strip_prefix(TRUST_PREFIX)?;
    let (id, key) = rest.split_once(':')?;
    if id.len() != 16 || key.len() < 16 {
        return None;
    }
    let mut out = [0u8; 8];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(id.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some((out, key))
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

pub struct SecureWriter {
    stream: Box<dyn Stream>,
    cipher: ChaCha20Poly1305,
    counter: u64,
}

pub struct SecureReader {
    stream: Box<dyn Stream>,
    cipher: ChaCha20Poly1305,
    counter: u64,
    /// byte ricevuti finora
    pub bytes: u64,
}

fn nonce(counter: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[..8].copy_from_slice(&counter.to_le_bytes());
    *Nonce::from_slice(&n)
}

impl SecureWriter {
    pub fn send(&mut self, msg: &Msg) -> io::Result<()> {
        let plain = bincode::serialize(msg).map_err(|_| bad("serializzazione"))?;
        let data =
            self.cipher.encrypt(&nonce(self.counter), plain.as_slice()).map_err(|_| bad("cifratura"))?;
        if data.len() > MAX_PACKET {
            return Err(bad("pacchetto troppo grande"));
        }
        self.counter += 1;
        let mut out = Vec::with_capacity(data.len() + 4);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&data);
        self.stream.write_all(&out)
    }

    pub fn close(&self) {
        self.stream.shutdown();
    }

    /// "TCP" o "P2P"
    pub fn kind(&self) -> &'static str {
        self.stream.kind()
    }
}

impl SecureReader {
    pub fn recv(&mut self) -> io::Result<Msg> {
        let mut len = [0u8; 4];
        self.stream.read_exact(&mut len)?;
        let len = u32::from_le_bytes(len) as usize;
        if len > MAX_PACKET {
            return Err(bad("pacchetto troppo grande"));
        }
        let mut data = vec![0u8; len];
        self.stream.read_exact(&mut data)?;
        self.bytes += len as u64 + 4;
        let plain =
            self.cipher.decrypt(&nonce(self.counter), data.as_slice()).map_err(|_| bad("dati alterati"))?;
        self.counter += 1;
        bincode::deserialize(&plain).map_err(|_| bad("messaggio non valido"))
    }
}

/// Chiavi derivate: conferma viewer, conferma host, viewer->host, host->viewer.
fn derive(shared: &[u8]) -> [[u8; 32]; 4] {
    let hk = Hkdf::<Sha256>::new(Some(MAGIC), shared);
    let labels: [&[u8]; 4] = [b"cv", b"ch", b"v2h", b"h2v"];
    labels.map(|l| {
        let mut k = [0u8; 32];
        hk.expand(l, &mut k).expect("lunghezza valida");
        k
    })
}

/// Confronto a tempo costante.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn channel(
    stream: Box<dyn Stream>,
    send: &[u8; 32],
    recv: &[u8; 32],
) -> io::Result<(SecureWriter, SecureReader)> {
    stream.set_timeouts(Some(IDLE_TIMEOUT), Some(IDLE_TIMEOUT))?;
    let other = stream.try_clone_box()?;
    Ok((
        SecureWriter { stream, cipher: ChaCha20Poly1305::new(Key::from_slice(send)), counter: 0 },
        SecureReader {
            stream: other,
            cipher: ChaCha20Poly1305::new(Key::from_slice(recv)),
            counter: 0,
            bytes: 0,
        },
    ))
}

/// Lato di chi controlla. La password non viaggia mai in rete (SPAKE2):
/// nemmeno il relay può provarla offline.
pub fn handshake_viewer<S: Stream + 'static>(
    s: S,
    password: &str,
) -> io::Result<(SecureWriter, SecureReader)> {
    let mut s: Box<dyn Stream> = Box::new(s);
    s.set_timeouts(Some(Duration::from_secs(15)), Some(Duration::from_secs(15)))?;
    let mut states = Vec::new();
    // Un dispositivo fidato si presenta con il suo identificativo: l'host cerca la sua chiave
    let (mut hello, password) = match parse_trust(password) {
        Some((id, key)) => ([&TRUST_MAGIC[..], &id[..]].concat(), key),
        None => (MAGIC.to_vec(), password),
    };
    // Due tentativi paralleli: l'host accetta la password temporanea o quella fissa
    for _ in 0..2 {
        let (st, m) = Spake2::<Ed25519Group>::start_a(
            &Password::new(password.as_bytes()),
            &Identity::new(b"viewer"),
            &Identity::new(b"host"),
        );
        states.push(st);
        hello.extend_from_slice(&m);
    }
    s.write_all(&hello)?;
    let mut status = [0u8; 1];
    s.read_exact(&mut status)?;
    match status[0] {
        0 => {}
        1 => return Err(bad("Troppi tentativi errati: riprova tra un minuto")),
        3 => return Err(bad("Versione diversa di AstroDesk: aggiorna entrambi i PC")),
        _ => return Err(bad("Il PC remoto è già in una sessione")),
    }
    let mut keys = Vec::new();
    let mut confirm = Vec::new();
    for st in states {
        let mut m = [0u8; 33];
        s.read_exact(&mut m)?;
        let shared = st.finish(&m).map_err(|_| bad("handshake non valido"))?;
        let k = derive(&shared);
        confirm.extend_from_slice(&k[0]);
        keys.push(k);
    }
    s.write_all(&confirm)?;
    let mut slot = [0u8; 1];
    s.read_exact(&mut slot)?;
    let k = keys.get(slot[0] as usize).ok_or_else(|| bad("Password errata"))?;
    let mut proof = [0u8; 32];
    s.read_exact(&mut proof)?;
    if !same(&proof, &k[1]) {
        return Err(bad("L'host non conosce la password"));
    }
    channel(s, &k[2], &k[3])
}

/// Risposta immediata dell'host quando non può accettare (1 = bloccato, 2 = occupato).
pub fn refuse<S: Stream>(mut s: S, code: u8) {
    let _ = s.set_timeouts(Some(Duration::from_secs(5)), Some(Duration::from_secs(5)));
    let mut hello = [0u8; 5 + 66];
    if s.read_exact(&mut hello).is_ok() {
        let _ = s.write_all(&[code]);
    }
}

/// Lato host. `passwords` sono al massimo due (temporanea e fissa).
/// Ritorna anche l'indice della password usata (0 = temporanea, 1 = fissa).
pub fn handshake_host<S: Stream + 'static>(
    s: S,
    passwords: &[String],
) -> io::Result<(SecureWriter, SecureReader, usize)> {
    handshake_host_trusted(s, passwords, |_| None).map(|(w, r, slot, _)| (w, r, slot))
}

/// Come `handshake_host`, ma accetta anche i dispositivi fidati: `trusted` dà la chiave di un
/// identificativo. Il quarto valore è l'identificativo, se è entrato un dispositivo fidato.
pub fn handshake_host_trusted<S: Stream + 'static>(
    s: S,
    passwords: &[String],
    trusted: impl Fn(&[u8; 8]) -> Option<String>,
) -> io::Result<(SecureWriter, SecureReader, usize, Option<[u8; 8]>)> {
    let mut s: Box<dyn Stream> = Box::new(s);
    s.set_timeouts(Some(Duration::from_secs(15)), Some(Duration::from_secs(15)))?;
    let mut magic = [0u8; 5];
    s.read_exact(&mut magic)?;
    let device = if &magic == TRUST_MAGIC {
        let mut id = [0u8; 8];
        s.read_exact(&mut id)?;
        Some(id)
    } else if &magic == MAGIC {
        None
    } else {
        // Stesso programma ma versione diversa: meglio dirlo
        if magic.starts_with(b"ADSK") {
            let _ = s.write_all(&[3]);
        }
        return Err(bad("client non riconosciuto"));
    };
    let mut hello = [0u8; 66];
    s.read_exact(&mut hello)?;
    // Un dispositivo fidato prova la sua chiave nel secondo slot, al posto della password fissa;
    // se è stato revocato lo slot resta con una password casuale e l'accesso fallisce
    let mut passwords = passwords.to_vec();
    if let Some(id) = &device {
        passwords.truncate(1);
        passwords.extend(trusted(id));
        if passwords.len() < 2 {
            passwords.resize(2, format!("{:032x}", OsRng.gen::<u128>()));
        }
    }
    let mut reply = vec![0u8];
    let mut keys = Vec::new();
    for i in 0..2 {
        // Slot non usato: password casuale impossibile da indovinare
        let pw = passwords.get(i).cloned().unwrap_or_else(|| format!("{:032x}", OsRng.gen::<u128>()));
        let (st, m) = Spake2::<Ed25519Group>::start_b(
            &Password::new(pw.as_bytes()),
            &Identity::new(b"viewer"),
            &Identity::new(b"host"),
        );
        let start = i * 33;
        let shared = st.finish(&hello[start..start + 33]).map_err(|_| bad("handshake non valido"))?;
        keys.push(derive(&shared));
        reply.extend_from_slice(&m);
    }
    s.write_all(&reply)?;
    let mut confirm = [0u8; 64];
    s.read_exact(&mut confirm)?;
    let found = (0..2).find(|&i| same(&confirm[i * 32..(i + 1) * 32], &keys[i][0]));
    let Some(i) = found else {
        let _ = s.write_all(&[0xFF]);
        return Err(bad("password errata"));
    };
    let mut ok = vec![i as u8];
    ok.extend_from_slice(&keys[i][1]);
    s.write_all(&ok)?;
    let (w, r) = channel(s, &keys[i][3], &keys[i][2])?;
    Ok((w, r, i, device.filter(|_| i == 1)))
}

/// Legge una riga byte per byte: non deve consumare i dati che seguono.
pub fn read_line(s: &mut TcpStream) -> io::Result<String> {
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    loop {
        s.read_exact(&mut b)?;
        if b[0] == b'\n' {
            break;
        }
        if line.len() >= 160 {
            return Err(bad("riga troppo lunga"));
        }
        line.push(b[0]);
    }
    String::from_utf8(line).map_err(|_| bad("riga non valida"))
}

pub fn write_line(s: &mut TcpStream, line: &str) -> io::Result<()> {
    s.write_all(format!("{line}\n").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (a, l.accept().unwrap().0)
    }

    #[test]
    fn canale_cifrato_nei_due_sensi() {
        let (v, h) = pair();
        let host = thread::spawn(move || handshake_host(h, &["temporanea".into(), "fissa".into()]).unwrap());
        let (mut vw, mut vr) = handshake_viewer(v, "fissa").unwrap();
        let (mut hw, mut hr, slot) = host.join().unwrap();
        assert_eq!(slot, 1);
        vw.send(&Msg::Ping(7)).unwrap();
        assert!(matches!(hr.recv().unwrap(), Msg::Ping(7)));
        hw.send(&Msg::Notice("ciao".into())).unwrap();
        assert!(matches!(vr.recv().unwrap(), Msg::Notice(t) if t == "ciao"));
    }

    #[test]
    fn dati_alterati_rifiutati() {
        let (v, h) = pair();
        let mut raw = v.try_clone().unwrap();
        let host = thread::spawn(move || handshake_host(h, &["pw".into()]).unwrap());
        let _viewer = handshake_viewer(v, "pw").unwrap();
        let (_, mut hr, _) = host.join().unwrap();
        raw.write_all(&[20, 0, 0, 0]).unwrap();
        raw.write_all(&[9; 20]).unwrap();
        assert!(hr.recv().is_err());
    }

    #[test]
    fn dispositivo_fidato_entra_con_la_sua_chiave() {
        let token = trust_token("0123456789abcdef", "chiave-lunga-del-dispositivo");
        let lookup = |id: &[u8; 8]| {
            (id == &[0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef])
                .then(|| "chiave-lunga-del-dispositivo".into())
        };
        let (v, h) = pair();
        let host = thread::spawn(move || handshake_host_trusted(h, &["temporanea".into()], lookup).unwrap());
        let (mut vw, _) = handshake_viewer(v, &token).unwrap();
        let (_, mut hr, slot, device) = host.join().unwrap();
        assert_eq!((slot, device), (1, Some([0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef])));
        vw.send(&Msg::Ping(3)).unwrap();
        assert!(matches!(hr.recv().unwrap(), Msg::Ping(3)));

        // Revocato: la chiave non vale più, e neppure la password fissa al suo posto
        let (v, h) = pair();
        let host = thread::spawn(move || {
            handshake_host_trusted(h, &["temporanea".into(), "chiave-lunga-del-dispositivo".into()], |_| None)
                .is_err()
        });
        assert!(handshake_viewer(v, &token).is_err());
        assert!(host.join().unwrap());

        // La password temporanea resta valida anche per chi si presenta come fidato
        let (v, h) = pair();
        let host = thread::spawn(move || {
            handshake_host_trusted(h, &["temporanea-lunga".into()], |_| None).unwrap().2
        });
        assert!(handshake_viewer(v, &trust_token("0123456789abcdef", "temporanea-lunga")).is_ok());
        assert_eq!(host.join().unwrap(), 0);

        // Un host vecchio legge 71 byte che iniziano con "ADSK" ma non sono MAGIC: risponde
        // "versione diversa" (stesso ramo di `versione_diversa_segnalata`)
        assert!(TRUST_MAGIC.starts_with(b"ADSK") && TRUST_MAGIC != MAGIC);
        assert!(parse_trust("~t1:xyz:abc").is_none());
        assert!(parse_trust("password normale").is_none());
    }

    #[test]
    fn versione_diversa_segnalata() {
        let (mut v, h) = pair();
        thread::spawn(move || handshake_host(h, &["pw".into()]).is_err());
        let mut hello = b"ADSK2".to_vec();
        hello.extend([0; 66]);
        v.write_all(&hello).unwrap();
        let mut status = [0; 1];
        v.read_exact(&mut status).unwrap();
        assert_eq!(status[0], 3);
    }
}
