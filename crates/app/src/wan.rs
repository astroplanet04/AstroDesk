//! Collegamento con l'ID senza relay. I due PC si trovano in tre modi, tentati insieme:
//! - DHT pubblica di BitTorrent: l'host si annuncia sotto un hash del proprio ID, il viewer lo
//!   cerca e lascia il proprio indirizzo in una "casella" che l'host controlla ogni pochi secondi;
//! - rete locale: il viewer chiede in broadcast chi ha quell'ID;
//! - codici di invito: gli indirizzi si scambiano a mano (copia e incolla), in entrambe le direzioni.
//!
//! Trovato l'indirizzo, entrambi bussano (UDP hole punching) e il viewer apre QUIC sullo stesso
//! socket. Sopra QUIC gira il solito handshake SPAKE2: chi conosce l'ID non entra senza password.
//!
//! Sul socket passano tre tipi di pacchetti, separati dal primo byte: i nostri di controllo
//! (0x00, vedi `p2p::hole`), i messaggi della DHT (dizionari bencode, iniziano con `d`) e QUIC.

use crate::dht::{self, Dht, Node};
use crate::p2p::{self, P2pStream, Role};
use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, Endpoint, EndpointConfig, Incoming, TokioRuntime, UdpPoller};
use std::collections::{HashMap, HashSet};
use std::io::{self, ErrorKind, IoSliceMut};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, UdpSocket as StdUdpSocket};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::ReadBuf;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::{interval, sleep, timeout, Instant};

/// Prima cosa che il viewer scrive nel flusso QUIC: distingue AstroDesk da altro traffico.
const WAN_TOKEN: &[u8] = b"ADSKWAN1";
/// Tempo massimo per trovare l'host e aprire la via diretta.
pub const DIAL_TIMEOUT: Duration = Duration::from_secs(45);
/// Con un invito c'è da mandare il codice di risposta e farlo incollare: serve più tempo.
pub const INVITE_TIMEOUT: Duration = Duration::from_secs(120);
const KNOCK_EVERY: Duration = Duration::from_millis(150);
/// Colpi mandati verso un indirizzo appena scoperto (circa 4 secondi).
const KNOCK_BURST: u32 = 28;
const ANNOUNCE_EVERY: Duration = Duration::from_secs(10 * 60);
const POLL_EVERY: Duration = Duration::from_secs(3);
const REKNOCK: Duration = Duration::from_secs(30);
/// Le caselle cambiano ogni 10 minuti: gli annunci vecchi spariscono da soli.
const BUCKET: u64 = 600;
const MAX_CANDIDATES: usize = 8;
const MAX_TARGETS: usize = 24;
/// Risposte a bussate sconosciute al secondo, per non diventare un amplificatore.
const MAX_REPLIES: u32 = 200;
const CHANNEL: usize = 512;
/// Socket aperti dal lato con NAT simmetrico: ognuno ha una porta pubblica diversa.
const SPRAY: usize = 64;
/// Durata dei tentativi contro un NAT simmetrico.
const HARD_FOR: Duration = Duration::from_secs(30);
/// Porte casuali provate al secondo verso un NAT simmetrico.
const PROBES_PER_SEC: u64 = 100;

/// Traccia su stderr con ADSK_DHT_DEBUG impostata.
macro_rules! trace {
    ($($t:tt)*) => {
        if std::env::var_os("ADSK_DHT_DEBUG").is_some() {
            eprintln!($($t)*);
        }
    };
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Dove l'host si annuncia.
fn host_key(id: &str) -> dht::Id {
    dht::key(&[b"astrodesk/host/v1/", id.as_bytes()])
}

/// Casella in cui chi vuole collegarsi lascia il proprio indirizzo.
fn inbox_key(id: &str, bucket: u64) -> dht::Id {
    dht::key(&[b"astrodesk/inbox/v1/", id.as_bytes(), b"/", &bucket.to_be_bytes()])
}

/// Porta "marcatore" annunciata insieme a quella vera. Alcuni nodi della DHT restituiscono
/// indirizzi inventati: valgono solo gli IP che hanno annunciato anche il marcatore.
fn marker(id: &str, what: &[u8]) -> u16 {
    let k = dht::key(&[b"astrodesk/marker/v1/", what, b"/", id.as_bytes()]);
    1024 + u16::from_be_bytes([k[0], k[1]]) % 64000
}

fn host_marker(id: &str) -> u16 {
    marker(id, b"host")
}

fn inbox_marker(id: &str, bucket: u64) -> u16 {
    marker(id, &bucket.to_be_bytes())
}

/// IP che hanno annunciato il marcatore, ciascuno con le sue porte vere.
fn genuine(peers: &[SocketAddrV4], mark: u16) -> Vec<(Ipv4Addr, Vec<u16>)> {
    let ips: HashSet<Ipv4Addr> = peers.iter().filter(|p| p.port() == mark).map(|p| *p.ip()).collect();
    let mut out: Vec<(Ipv4Addr, Vec<u16>)> = ips.into_iter().map(|ip| (ip, Vec::new())).collect();
    for (ip, ports) in &mut out {
        ports.extend(peers.iter().filter(|p| p.ip() == ip && p.port() != mark).map(|p| p.port()));
        ports.sort_unstable();
        ports.dedup();
    }
    out
}

/// Intervallo in cui un NAT simmetrico sceglie le porte: quello osservato, un po' allargato.
/// Con porte molto sparse (annunci vecchi) si resta attorno alla mediana.
fn port_range(ports: &[u16]) -> Option<(u16, u16)> {
    if ports.len() < 2 {
        return None;
    }
    let (mut lo, mut hi) = (ports[0], ports[ports.len() - 1]);
    if hi - lo > 8000 {
        let mid = ports[ports.len() / 2];
        (lo, hi) = (mid.saturating_sub(2000), mid.saturating_add(2000));
    }
    Some((lo.saturating_sub(500).max(1024), hi.saturating_add(500)))
}

// ---------------------------------------------------------------------------------------------
// Socket condiviso tra QUIC, DHT e pacchetti di controllo

type Packets = mpsc::Receiver<(Vec<u8>, SocketAddr)>;

#[derive(Debug)]
struct Mux {
    io: Arc<UdpSocket>,
    ctrl: mpsc::Sender<(Vec<u8>, SocketAddr)>,
    dht: mpsc::Sender<(Vec<u8>, SocketAddr)>,
}

#[derive(Debug)]
struct Writable(Arc<UdpSocket>);

impl UdpPoller for Writable {
    fn poll_writable(self: Pin<&mut Self>, cx: &mut Context) -> Poll<io::Result<()>> {
        self.0.poll_send_ready(cx)
    }
}

/// Errori che non riguardano il socket ma un singolo pacchetto.
fn transient(e: &io::Error) -> bool {
    // Windows segnala così un ICMP "porta chiusa" o un datagramma più grande del buffer
    matches!(e.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused | ErrorKind::Interrupted)
        || e.raw_os_error() == Some(10040)
}

impl AsyncUdpSocket for Mux {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(Writable(self.io.clone()))
    }

    fn try_send(&self, transmit: &Transmit) -> io::Result<()> {
        match self.io.try_send_to(transmit.contents, transmit.destination) {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == ErrorKind::WouldBlock => Err(e),
            // Come quinn-udp: un pacchetto non partito è un pacchetto perso, non un socket rotto
            Err(_) => Ok(()),
        }
    }

    fn poll_recv(
        &self,
        cx: &mut Context,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        for _ in 0..64 {
            let mut buf = ReadBuf::new(&mut bufs[0]);
            let from = match self.io.poll_recv_from(cx, &mut buf) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Ok(from)) => from,
                Poll::Ready(Err(e)) if transient(&e) => continue,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
            };
            let n = buf.filled().len();
            let data = &bufs[0][..n];
            // Un IPv4 visto da un socket IPv6 arriva come ::ffff:a.b.c.d
            let from = SocketAddr::new(from.ip().to_canonical(), from.port());
            if data.first() == Some(&0) {
                let _ = self.ctrl.try_send((data.to_vec(), from));
                continue;
            }
            if dht::is_krpc(data) {
                let _ = self.dht.try_send((data.to_vec(), from));
                continue;
            }
            meta[0] = RecvMeta { addr: from, len: n, stride: n, ..Default::default() };
            return Poll::Ready(Ok(1));
        }
        // Tanti pacchetti non QUIC di fila: si lascia lavorare il resto e si riprende subito
        cx.waker().wake_by_ref();
        Poll::Pending
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.io.local_addr()
    }
}

/// Un socket con il suo endpoint QUIC e i canali dei pacchetti non QUIC.
struct Side {
    socket: Arc<UdpSocket>,
    endpoint: Endpoint,
    ctrl: Packets,
    dht: Packets,
}

fn bind(addr: SocketAddr) -> io::Result<StdUdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
    if addr.is_ipv6() {
        // Su Linux [::] prenderebbe anche l'IPv4 e la porta risulterebbe occupata
        socket.set_only_v6(true)?;
    }
    socket.bind(&addr.into())?;
    socket.set_nonblocking(true)?;
    Ok(socket.into())
}

/// Da chiamare dentro il runtime di `p2p`.
fn open_side(addr: SocketAddr, server: bool) -> io::Result<Side> {
    let std = bind(addr)?;
    if addr.is_ipv4() {
        let _ = std.set_broadcast(true);
    }
    side_from(Arc::new(UdpSocket::from_std(std)?), server)
}

/// QUIC su un socket già aperto. Chi altro tiene il socket può solo scrivere: legge il Mux.
fn side_from(socket: Arc<UdpSocket>, server: bool) -> io::Result<Side> {
    let (ctrl_tx, ctrl) = mpsc::channel(CHANNEL);
    let (dht_tx, dht) = mpsc::channel(CHANNEL);
    let mux = Arc::new(Mux { io: socket.clone(), ctrl: ctrl_tx, dht: dht_tx });
    let mut config = EndpointConfig::default();
    config.grease_quic_bit(false);
    let server = if server { Some(p2p::server_config()?) } else { None };
    let endpoint = Endpoint::new_with_abstract_socket(config, server, mux, Arc::new(TokioRuntime))?;
    Ok(Side { socket, endpoint, ctrl, dht })
}

// ---------------------------------------------------------------------------------------------
// Indirizzi di questo PC

/// IP con cui questo PC esce verso internet. Non manda pacchetti: `connect` su UDP sceglie solo
/// l'interfaccia.
pub fn local_ip(v6: bool) -> Option<IpAddr> {
    let (bind, probe): (SocketAddr, SocketAddr) = if v6 {
        ((Ipv6Addr::UNSPECIFIED, 0).into(), "[2001:4860:4860::8888]:53".parse().ok()?)
    } else {
        ((Ipv4Addr::UNSPECIFIED, 0).into(), "8.8.8.8:53".parse().ok()?)
    };
    let s = StdUdpSocket::bind(bind).ok()?;
    s.connect(probe).ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

/// IPv6 raggiungibile da internet (non link-local né ULA).
fn global_v6(ip: Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    (first & 0xe000) == 0x2000
}

#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
fn public_v4(ip: Ipv4Addr) -> bool {
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_documentation()
        // 100.64.0.0/10: CGNAT dell'operatore
        || (ip.octets()[0] == 100 && (ip.octets()[1] & 0xc0) == 64))
}

// ---------------------------------------------------------------------------------------------
// Codici di invito

const BASE32: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const INVITE_PREFIX: &str = "AD1-";
const REPLY_PREFIX: &str = "AR1-";

fn base32(data: &[u8]) -> String {
    let (mut out, mut acc, mut bits) = (String::new(), 0u32, 0);
    for &b in data {
        acc = (acc << 8) | b as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(BASE32[((acc >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(BASE32[((acc << (5 - bits)) & 31) as usize] as char);
    }
    out
}

fn unbase32(text: &str) -> Option<Vec<u8>> {
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
    for c in text.chars().filter(|c| !c.is_whitespace() && *c != '-') {
        let c = c.to_ascii_uppercase();
        // lettere facili da confondere
        let c = match c {
            'O' => '0',
            'I' => '1',
            c => c,
        };
        let v = BASE32.iter().position(|&b| b as char == c)? as u32;
        acc = (acc << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

fn checksum(data: &[u8]) -> [u8; 2] {
    let (mut a, mut b) = (0u16, 0u16);
    for &x in data {
        a = (a + x as u16) % 255;
        b = (b + a) % 255;
    }
    [a as u8, b as u8]
}

fn pack(kind: u8, id: Option<u32>, addrs: &[SocketAddr]) -> Vec<u8> {
    let mut out = vec![kind];
    if let Some(id) = id {
        out.extend_from_slice(&id.to_be_bytes());
    }
    for a in addrs.iter().take(MAX_CANDIDATES) {
        match a.ip() {
            IpAddr::V4(ip) => {
                out.push(4);
                out.extend_from_slice(&ip.octets());
            }
            IpAddr::V6(ip) => {
                out.push(6);
                out.extend_from_slice(&ip.octets());
            }
        }
        out.extend_from_slice(&a.port().to_be_bytes());
    }
    let sum = checksum(&out);
    out.extend_from_slice(&sum);
    out
}

fn unpack(data: &[u8], kind: u8, with_id: bool) -> Option<(Option<u32>, Vec<SocketAddr>)> {
    let (body, sum) = data.split_at(data.len().checked_sub(2)?);
    if checksum(body) != sum || body.first() != Some(&kind) {
        return None;
    }
    let mut rest = &body[1..];
    let id = if with_id {
        let id = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?);
        rest = &rest[4..];
        Some(id)
    } else {
        None
    };
    let mut addrs = Vec::new();
    while !rest.is_empty() {
        let len = match rest[0] {
            4 => 4,
            6 => 16,
            _ => return None,
        };
        let ip = rest.get(1..1 + len)?;
        let port = u16::from_be_bytes(rest.get(1 + len..3 + len)?.try_into().ok()?);
        let ip: IpAddr = if len == 4 {
            Ipv4Addr::from(<[u8; 4]>::try_from(ip).ok()?).into()
        } else {
            Ipv6Addr::from(<[u8; 16]>::try_from(ip).ok()?).into()
        };
        if port != 0 && addrs.len() < MAX_CANDIDATES {
            addrs.push(SocketAddr::new(ip, port));
        }
        rest = &rest[3 + len..];
    }
    (!addrs.is_empty()).then_some((id, addrs))
}

fn pretty_code(prefix: &str, data: &[u8]) -> String {
    let mut out = prefix.to_string();
    for (i, c) in base32(data).chars().enumerate() {
        if i > 0 && i % 5 == 0 {
            out.push('-');
        }
        out.push(c);
    }
    out
}

/// Invito dell'host: il suo ID e gli indirizzi a cui provare.
#[derive(Debug, Clone, PartialEq)]
pub struct Invite {
    pub id: String,
    pub addrs: Vec<SocketAddr>,
}

pub fn encode_invite(id: &str, addrs: &[SocketAddr]) -> Option<String> {
    let n: u32 = id.parse().ok()?;
    Some(pretty_code(INVITE_PREFIX, &pack(b'I', Some(n), addrs)))
}

fn strip_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let text = text.trim();
    (text.len() > prefix.len() && text[..prefix.len()].eq_ignore_ascii_case(prefix))
        .then(|| &text[prefix.len()..])
}

pub fn parse_invite(text: &str) -> Option<Invite> {
    let data = unbase32(strip_prefix(text, INVITE_PREFIX)?)?;
    let (id, addrs) = unpack(&data, b'I', true)?;
    Some(Invite { id: format!("{:09}", id?), addrs })
}

pub fn is_invite(text: &str) -> bool {
    strip_prefix(text, INVITE_PREFIX).is_some()
}

pub fn encode_reply(addrs: &[SocketAddr]) -> String {
    pretty_code(REPLY_PREFIX, &pack(b'R', None, addrs))
}

pub fn parse_reply(text: &str) -> Option<Vec<SocketAddr>> {
    let data = unbase32(strip_prefix(text, REPLY_PREFIX)?)?;
    Some(unpack(&data, b'R', false)?.1)
}

// ---------------------------------------------------------------------------------------------
// Bussare

/// Indirizzi verso cui bussare, ciascuno con i colpi che restano (None = finché serve).
#[derive(Default)]
struct Targets(Mutex<HashMap<SocketAddr, Option<u32>>>);

impl Targets {
    fn add(&self, addr: SocketAddr, burst: Option<u32>) {
        let addr = SocketAddr::new(addr.ip().to_canonical(), addr.port());
        let mut map = self.0.lock().unwrap();
        if map.len() < MAX_TARGETS || map.contains_key(&addr) {
            let left = map.entry(addr).or_insert(burst);
            // un nuovo avvistamento ricarica i colpi
            if let (Some(l), Some(b)) = (left.as_mut(), burst) {
                *l = (*l).max(b);
            } else {
                *left = None;
            }
        }
    }

    /// Indirizzi da colpire ora; consuma un colpo da ciascuno.
    fn tick(&self) -> Vec<SocketAddr> {
        let mut map = self.0.lock().unwrap();
        let out = map.keys().copied().collect();
        map.retain(|_, left| match left {
            None => true,
            Some(n) => {
                *n = n.saturating_sub(1);
                *n > 0
            }
        });
        out
    }
}

async fn knock_loop(v4: Arc<UdpSocket>, v6: Option<Arc<UdpSocket>>, targets: Arc<Targets>, packet: Vec<u8>) {
    let mut tick = interval(KNOCK_EVERY);
    loop {
        tick.tick().await;
        for to in targets.tick() {
            let socket = if to.is_ipv4() { Some(&v4) } else { v6.as_ref() };
            if let Some(s) = socket {
                let _ = s.send_to(&packet, to).await;
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// NAT simmetrico (tecnica "birthday")
//
// Un NAT simmetrico usa una porta pubblica diversa per ogni destinazione: quella vista dalla DHT
// non vale verso l'altro PC. Il lato "difficile" apre SPRAY socket che bussano tutti verso
// l'altro, creando altrettante porte aperte; il lato "facile" prova porte a caso nell'intervallo
// osservato finché ne trova una. Con 64 porte aperte su qualche migliaio bastano pochi secondi.

/// Prova porte a caso di `ip` nell'intervallo dato.
async fn probe(socket: Arc<UdpSocket>, ip: Ipv4Addr, (lo, hi): (u16, u16), packet: Vec<u8>) {
    let mut tick = interval(Duration::from_millis(1000 / PROBES_PER_SEC));
    let end = Instant::now() + HARD_FOR;
    while Instant::now() < end {
        tick.tick().await;
        let port = rand::Rng::gen_range(&mut rand::thread_rng(), lo..=hi);
        let _ = socket.send_to(&packet, SocketAddr::from((ip, port))).await;
    }
}

/// Apre SPRAY socket che bussano verso `targets`. Ritorna il primo che riceve `expected`, con il
/// mittente, dopo avergli risposto.
async fn spray(
    targets: Vec<SocketAddr>,
    packet: Vec<u8>,
    expected: Vec<u8>,
) -> Option<(Arc<UdpSocket>, SocketAddr)> {
    let (tx, mut rx) = mpsc::channel(1);
    let mut set = JoinSet::new();
    for _ in 0..SPRAY {
        let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await else { break };
        let socket = Arc::new(socket);
        let (targets, packet, expected, tx) = (targets.clone(), packet.clone(), expected.clone(), tx.clone());
        set.spawn(async move {
            let mut tick = interval(Duration::from_millis(250));
            let mut buf = [0u8; 64];
            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        for t in &targets {
                            let _ = socket.send_to(&packet, t).await;
                        }
                    }
                    got = socket.recv_from(&mut buf) => {
                        // gli errori sono ICMP di porte chiuse (Windows): si continua
                        let Ok((n, from)) = got else { continue };
                        if buf[..n] == expected[..] {
                            let _ = socket.send_to(&packet, from).await;
                            let _ = tx.send((socket.clone(), from)).await;
                            return;
                        }
                    }
                }
            }
        });
    }
    let won = timeout(HARD_FOR, rx.recv()).await.ok().flatten();
    set.abort_all();
    won
}

// ---------------------------------------------------------------------------------------------
// Lato host

/// Stato mostrato nell'interfaccia.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct BeaconStatus {
    /// raggiungibile con l'ID tramite la DHT
    pub online: bool,
    pub text: String,
    pub invite: String,
}

/// Quello che l'host sa dei propri indirizzi.
#[derive(Default)]
struct Seen {
    external: Option<SocketAddrV4>,
    upnp: Option<SocketAddrV4>,
}

/// Il PC controllato in ascolto: annunci sulla DHT, risposte alle bussate, QUIC in ingresso.
pub struct Beacon {
    pub id: String,
    pub port: u16,
    status: Arc<Mutex<BeaconStatus>>,
    targets: Arc<Targets>,
    tasks: JoinSet<()>,
    endpoints: Vec<Endpoint>,
}

pub type OnStream = Arc<dyn Fn(P2pStream) + Send + Sync>;

impl Beacon {
    /// Prova la porta indicata; se è occupata ne usa una a caso (la rete locale allora non lo trova
    /// in broadcast, la DHT sì).
    pub fn start(id: &str, port: u16, upnp: bool, on_stream: OnStream) -> io::Result<Beacon> {
        let rt = p2p::runtime()?;
        let _guard = rt.enter();
        let v4 = open_side((Ipv4Addr::UNSPECIFIED, port).into(), true)
            .or_else(|_| open_side((Ipv4Addr::UNSPECIFIED, 0).into(), true))?;
        let port = v4.socket.local_addr()?.port();
        let v6 = open_side((Ipv6Addr::UNSPECIFIED, port).into(), true)
            .or_else(|_| open_side((Ipv6Addr::UNSPECIFIED, 0).into(), true))
            .ok();

        let status = Arc::new(Mutex::new(BeaconStatus {
            text: "Ricerca della rete P2P".into(),
            ..Default::default()
        }));
        let targets = Arc::new(Targets::default());
        let seen = Arc::new(Mutex::new(Seen::default()));
        let mut tasks = JoinSet::new();
        let mut endpoints = vec![v4.endpoint.clone()];
        let id = id.to_string();
        let id_copy = id.clone();

        let Side { socket: s4, endpoint: e4, ctrl: c4, dht: d4 } = v4;
        let dht = Dht::new(s4.clone(), d4);
        let s6 = v6.as_ref().map(|s| s.socket.clone());
        tasks.spawn_on(
            knock_loop(s4.clone(), s6.clone(), targets.clone(), p2p::hole(&id, Role::Host)),
            rt.handle(),
        );
        tasks.spawn_on(answer(s4.clone(), c4, id.clone()), rt.handle());
        tasks.spawn_on(accept_loop(e4, on_stream.clone()), rt.handle());
        if let Some(Side { socket, endpoint, ctrl, dht: _ }) = v6 {
            endpoints.push(endpoint.clone());
            tasks.spawn_on(answer(socket, ctrl, id.clone()), rt.handle());
            tasks.spawn_on(accept_loop(endpoint, on_stream.clone()), rt.handle());
        }
        let ctx = Presence {
            dht,
            socket: s4.clone(),
            id: id.clone(),
            targets: targets.clone(),
            on_stream: on_stream.clone(),
        };
        tasks.spawn_on(presence(ctx, seen.clone(), status.clone()), rt.handle());
        if upnp {
            tasks.spawn_on(keep_upnp(port, seen.clone()), rt.handle());
        }
        let invite_status = status.clone();
        tasks.spawn_on(
            async move {
                // il codice di invito segue gli indirizzi che cambiano
                loop {
                    let code = invite_code(&id, port, &seen.lock().unwrap(), s6.is_some());
                    invite_status.lock().unwrap().invite = code.unwrap_or_default();
                    sleep(Duration::from_secs(5)).await;
                }
            },
            rt.handle(),
        );
        Ok(Beacon { id: id_copy, port, status, targets, tasks, endpoints })
    }

    pub fn status(&self) -> BeaconStatus {
        self.status.lock().unwrap().clone()
    }

    /// Indirizzi da un codice di risposta: si bussa verso di loro per mezzo minuto.
    pub fn add_reply(&self, addrs: &[SocketAddr]) {
        for a in addrs {
            self.targets.add(*a, Some((30_000 / KNOCK_EVERY.as_millis()) as u32));
        }
    }
}

impl Drop for Beacon {
    fn drop(&mut self) {
        self.tasks.abort_all();
        for e in &self.endpoints {
            e.close(0u32.into(), b"");
        }
    }
}

fn invite_code(id: &str, port: u16, seen: &Seen, v6: bool) -> Option<String> {
    let mut addrs: Vec<SocketAddr> = Vec::new();
    let mut push = |a: SocketAddr| {
        if !addrs.contains(&a) {
            addrs.push(a);
        }
    };
    if let Some(a) = seen.upnp {
        push(a.into());
    }
    if let Some(a) = seen.external {
        push(a.into());
    }
    if let Some(ip) = local_ip(false) {
        push(SocketAddr::new(ip, port));
    }
    if v6 {
        if let Some(ip) = local_ip(true).filter(|ip| matches!(ip, IpAddr::V6(v) if global_v6(*v))) {
            push(SocketAddr::new(ip, port));
        }
    }
    encode_invite(id, &addrs)
}

/// Risponde a chi bussa con il nostro ID. Il limite al secondo evita di rispondere a raffica a
/// pacchetti con mittente falsificato.
async fn answer(socket: Arc<UdpSocket>, mut ctrl: Packets, id: String) {
    let (expected, reply) = (p2p::hole(&id, Role::Viewer), p2p::hole(&id, Role::Host));
    let (mut window, mut sent) = (Instant::now(), 0u32);
    while let Some((data, from)) = ctrl.recv().await {
        if data != expected {
            continue;
        }
        if window.elapsed() >= Duration::from_secs(1) {
            (window, sent) = (Instant::now(), 0);
        }
        if sent < MAX_REPLIES {
            sent += 1;
            let _ = socket.send_to(&reply, from).await;
        }
    }
}

async fn accept_loop(endpoint: Endpoint, on_stream: OnStream) {
    let mut pending = JoinSet::new();
    loop {
        tokio::select! {
            incoming = endpoint.accept(), if pending.len() < MAX_CANDIDATES => {
                let Some(incoming) = incoming else { return };
                pending.spawn(welcome(incoming));
            }
            Some(done) = pending.join_next() => {
                if let Ok(Ok(stream)) = done {
                    let on_stream = on_stream.clone();
                    // l'autenticazione blocca: fuori dal runtime
                    std::thread::spawn(move || on_stream(stream));
                }
            }
        }
    }
}

async fn welcome(incoming: Incoming) -> io::Result<P2pStream> {
    let attempt = async {
        let connection = incoming.accept()?.await?;
        let (mut tx, mut rx) = connection.accept_bi().await?;
        let mut got = [0u8; WAN_TOKEN.len()];
        rx.read_exact(&mut got).await.map_err(io::Error::other)?;
        if got != WAN_TOKEN {
            return Err(ErrorKind::PermissionDenied.into());
        }
        tx.write_all(&[1]).await?;
        Ok(P2pStream::new(connection, tx, rx))
    };
    timeout(Duration::from_secs(10), attempt).await.map_err(|_| io::Error::from(ErrorKind::TimedOut))?
}

/// Quello che serve all'host per farsi trovare e andare incontro a chi lo cerca.
struct Presence {
    dht: Arc<Dht>,
    socket: Arc<UdpSocket>,
    id: String,
    targets: Arc<Targets>,
    on_stream: OnStream,
}

/// Annunci sulla DHT e controllo della casella.
async fn presence(ctx: Presence, seen: Arc<Mutex<Seen>>, status: Arc<Mutex<BeaconStatus>>) {
    let Presence { dht, socket, id, targets, on_stream } = ctx;
    let set = |online: bool, text: &str| {
        let mut s = status.lock().unwrap();
        s.online = online;
        s.text = text.into();
    };
    let me = host_key(&id);
    let mut announced: Option<(Instant, Option<SocketAddrV4>, Option<SocketAddrV4>)> = None;
    // nodi vicini a ciascuna casella, per controllarla con un solo giro di domande
    let mut boxes: HashMap<u64, Vec<(Node, Vec<u8>)>> = HashMap::new();
    // Ultima raffica verso ciascun indirizzo della casella. Gli annunci restano lì per minuti e
    // alcuni nodi aggiungono indirizzi a caso: si bussa a ognuno al massimo ogni 30 secondi.
    let mut knocked: HashMap<Ipv4Addr, Instant> = HashMap::new();
    let mut retry = Duration::from_secs(5);
    loop {
        if dht.bootstrap().await < 8 {
            set(false, "Rete P2P non raggiungibile, nuovo tentativo a breve");
            sleep(retry).await;
            retry = (retry * 2).min(Duration::from_secs(120));
            continue;
        }
        retry = Duration::from_secs(5);
        let external = dht.external();
        let upnp = seen.lock().unwrap().upnp;
        seen.lock().unwrap().external = external.map(|a| SocketAddrV4::new(*a.ip(), a.port()));
        let stale =
            announced.is_none_or(|(at, e, u)| at.elapsed() >= ANNOUNCE_EVERY || e != external || u != upnp);
        if stale {
            let found = dht.lookup(me, true).await;
            let mut ok = dht.announce_to(me, &found.closest, None).await;
            dht.announce_to(me, &found.closest, Some(host_marker(&id))).await;
            if let Some(u) = upnp {
                ok += dht.announce_to(me, &found.closest, Some(u.port())).await;
            }
            if ok > 0 {
                announced = Some((Instant::now(), external, upnp));
                set(true, "Online con l'ID (rete P2P)");
            } else {
                set(false, "Annuncio sulla rete P2P non riuscito, nuovo tentativo");
                sleep(Duration::from_secs(10)).await;
                continue;
            }
        }
        // Casella attuale e precedente: tollera orologi un po' sfasati
        let bucket = now_secs() / BUCKET;
        boxes.retain(|b, _| *b + 1 >= bucket);
        for b in [bucket.saturating_sub(1), bucket] {
            let key = inbox_key(&id, b);
            let peers = match boxes.get(&b) {
                Some(closest) if closest.len() >= 3 => dht.peers_from(key, closest).await,
                _ => {
                    let found = dht.lookup(key, true).await;
                    if !found.closest.is_empty() {
                        boxes.insert(b, found.closest);
                    }
                    found.peers
                }
            };
            for (ip, ports) in genuine(&peers, inbox_marker(&id, b)) {
                if knocked.get(&ip).is_some_and(|t| t.elapsed() < REKNOCK) || ports.is_empty() {
                    continue;
                }
                knocked.insert(ip, Instant::now());
                let hard = dht.seen_ports().len() >= 2;
                trace!("host: in casella {ip} {ports:?}, nostro NAT simmetrico: {hard}");
                for p in &ports {
                    targets.add(SocketAddr::from((ip, *p)), Some(KNOCK_BURST));
                }
                // NAT simmetrico dall'altra parte: porte a caso nel suo intervallo
                if let Some(range) = port_range(&ports) {
                    tokio::spawn(probe(socket.clone(), ip, range, p2p::hole(&id, Role::Host)));
                }
                // NAT simmetrico da questa parte: tanti socket verso di lui
                if hard {
                    let addrs = ports.iter().map(|p| SocketAddr::from((ip, *p))).collect();
                    tokio::spawn(spray_host(id.clone(), addrs, on_stream.clone()));
                }
            }
            knocked.retain(|_, t| t.elapsed() < Duration::from_secs(BUCKET * 2));
        }
        // ogni tanto i nodi vicini a una casella si rinnovano
        if boxes.values().any(|c| c.len() < 3) {
            boxes.clear();
        }
        sleep(POLL_EVERY).await;
        // ogni minuto si rifà la ricerca completa della casella
        if now_secs() % 60 < POLL_EVERY.as_secs() {
            boxes.clear();
        }
    }
}

/// Host dietro NAT simmetrico: il socket su cui arriva il viewer diventa un endpoint QUIC che
/// accetta quella sola connessione.
async fn spray_host(id: String, viewer: Vec<SocketAddr>, on_stream: OnStream) {
    let Some((socket, from)) = spray(viewer, p2p::hole(&id, Role::Host), p2p::hole(&id, Role::Viewer)).await
    else {
        return;
    };
    trace!("host: spray riuscito verso {from}");
    let Ok(Side { endpoint, ctrl, .. }) = side_from(socket.clone(), true) else { return };
    let accept = async {
        let incoming = endpoint.accept().await?;
        welcome(incoming).await.ok()
    };
    let got = tokio::select! {
        got = timeout(HARD_FOR, accept) => got.ok().flatten(),
        () = answer(socket, ctrl, id) => None,
    };
    if let Some(stream) = got {
        std::thread::spawn(move || on_stream(stream));
    }
}

#[cfg(feature = "desktop")]
async fn keep_upnp(port: u16, seen: Arc<Mutex<Seen>>) {
    loop {
        let mapped = tokio::task::spawn_blocking(move || crate::upnp::map(port)).await.ok().flatten();
        seen.lock().unwrap().upnp = mapped.filter(|a| public_v4(*a.ip()));
        // la mappatura dura un'ora: la si rinnova molto prima
        sleep(if mapped.is_some() { Duration::from_secs(20 * 60) } else { Duration::from_secs(5 * 60) })
            .await;
    }
}

#[cfg(not(feature = "desktop"))]
async fn keep_upnp(_port: u16, _seen: Arc<Mutex<Seen>>) {}

// ---------------------------------------------------------------------------------------------
// Lato di chi controlla

/// Codice di risposta della connessione in corso, da mostrare a chi si collega con un invito.
/// Numero del tentativo e codice. Un tentativo annullato può finire dopo l'inizio di quello
/// nuovo: il numero impedisce che tocchi il codice dell'altro.
static REPLY: Mutex<Option<(u64, String)>> = Mutex::new(None);
static ATTEMPT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn reply_code() -> Option<String> {
    REPLY.lock().unwrap().as_ref().map(|(_, code)| code.clone())
}

fn set_reply(attempt: u64, code: Option<String>) {
    let mut reply = REPLY.lock().unwrap();
    let current = ATTEMPT.load(std::sync::atomic::Ordering::SeqCst);
    if attempt == current {
        *reply = code.map(|c| (attempt, c));
    }
}

struct ReplyGuard(u64);

impl Drop for ReplyGuard {
    fn drop(&mut self) {
        set_reply(self.0, None);
    }
}

/// Collegamento all'host con questo ID, trovato sulla DHT o in rete locale.
pub fn dial_id(id: &str, limit: Duration) -> io::Result<P2pStream> {
    p2p::runtime()?.block_on(reach(id.to_string(), Vec::new(), true, None, limit))
}

/// Collegamento con un codice di invito. Mentre prova pubblica il codice di risposta.
pub fn dial_invite(invite: &Invite, limit: Duration) -> io::Result<P2pStream> {
    let attempt = ATTEMPT.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    let _guard = ReplyGuard(attempt);
    p2p::runtime()?.block_on(reach(invite.id.clone(), invite.addrs.clone(), false, Some(attempt), limit))
}

async fn reach(
    id: String,
    known: Vec<SocketAddr>,
    use_dht: bool,
    reply: Option<u64>,
    limit: Duration,
) -> io::Result<P2pStream> {
    if id.len() != 9 || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(io::Error::new(ErrorKind::InvalidInput, "ID non valido"));
    }
    let v4 = open_side((Ipv4Addr::UNSPECIFIED, 0).into(), false)?;
    let v6 = open_side((Ipv6Addr::UNSPECIFIED, 0).into(), false).ok();
    let targets = Arc::new(Targets::default());
    for a in &known {
        targets.add(*a, None);
    }
    // Rete locale: chi ha questo ID risponde anche al broadcast
    targets.add((Ipv4Addr::BROADCAST, astro_protocol::DIRECT_PORT).into(), None);

    let mut tasks = JoinSet::new();
    let s6 = v6.as_ref().map(|s| s.socket.clone());
    tasks.spawn(knock_loop(v4.socket.clone(), s6, targets.clone(), p2p::hole(&id, Role::Viewer)));

    let Side { socket: s4, endpoint: e4, ctrl: mut c4, dht: d4 } = v4;
    let dht = Dht::new(s4.clone(), d4);
    // Stato della ricerca, per un errore che dica cosa è andato storto
    let found_host = Arc::new(Mutex::new(false));
    // connessioni aperte dai socket dello spray (nostro NAT simmetrico)
    let (win_tx, mut wins) = mpsc::channel::<P2pStream>(1);
    if use_dht {
        let seeker = Seeker {
            dht: dht.clone(),
            socket: s4.clone(),
            id: id.clone(),
            targets: targets.clone(),
            found: found_host.clone(),
            wins: win_tx,
        };
        tasks.spawn(seek(seeker));
    }
    if let Some(attempt) = reply {
        let (dht, port) = (dht.clone(), s4.local_addr()?.port());
        let v6_port = v6.as_ref().and_then(|s| s.socket.local_addr().ok()).map(|a| a.port());
        tasks.spawn(async move { publish_reply(attempt, dht, port, v6_port).await });
    }

    let (mut e6, mut c6) = (None, None);
    if let Some(Side { endpoint, ctrl, .. }) = v6 {
        (e6, c6) = (Some(endpoint), Some(ctrl));
    }
    let expected = p2p::hole(&id, Role::Host);
    let mut dialing: HashSet<SocketAddr> = HashSet::new();
    let mut attempts = JoinSet::new();
    let deadline = Instant::now() + limit;
    let result = loop {
        let packet = tokio::select! {
            p = c4.recv() => p,
            p = async { match c6.as_mut() { Some(c) => c.recv().await, None => std::future::pending().await } } => p,
            Some(done) = attempts.join_next() => {
                if let Ok(Ok(stream)) = done {
                    break Ok(stream);
                }
                continue;
            }
            Some(stream) = wins.recv() => break Ok(stream),
            () = tokio::time::sleep_until(deadline) => break Err(failure(*found_host.lock().unwrap(), use_dht)),
        };
        let Some((data, from)) = packet else { continue };
        trace!("viewer: pacchetto di controllo da {from}");
        if data != expected || dialing.len() >= MAX_CANDIDATES || !dialing.insert(from) {
            continue;
        }
        let endpoint = if from.is_ipv4() { Some(e4.clone()) } else { e6.clone() };
        if let Some(endpoint) = endpoint {
            attempts.spawn(dial(endpoint, from));
        }
    };
    tasks.abort_all();
    attempts.abort_all();
    result
}

fn failure(found: bool, use_dht: bool) -> io::Error {
    let text = if !use_dht {
        "Nessuna risposta dall'altro PC: manda il codice di risposta e assicurati che lo incolli"
    } else if found {
        "PC trovato, ma le due reti bloccano il collegamento diretto: prova con un codice di invito o un relay"
    } else {
        "PC non raggiungibile (spento, offline, ID errato o P2P disattivato)"
    };
    io::Error::new(ErrorKind::TimedOut, text)
}

/// Quello che serve al viewer per cercare l'host.
struct Seeker {
    dht: Arc<Dht>,
    socket: Arc<UdpSocket>,
    id: String,
    targets: Arc<Targets>,
    found: Arc<Mutex<bool>>,
    wins: mpsc::Sender<P2pStream>,
}

/// Cerca l'host sulla DHT e lascia il nostro indirizzo nella sua casella.
async fn seek(s: Seeker) {
    let Seeker { dht, socket, id, targets, found, wins } = s;
    if dht.bootstrap().await == 0 {
        return;
    }
    let me = host_key(&id);
    let post = {
        let (dht, id) = (dht.clone(), id.clone());
        async move {
            loop {
                let now = now_secs();
                let mut buckets = vec![now / BUCKET];
                // vicino al cambio di casella ci si lascia anche nella prossima
                if now % BUCKET > BUCKET - 60 {
                    buckets.push(now / BUCKET + 1);
                }
                for b in buckets {
                    let key = inbox_key(&id, b);
                    let near = dht.lookup(key, true).await;
                    dht.announce_to(key, &near.closest, None).await;
                    dht.announce_to(key, &near.closest, Some(inbox_marker(&id, b))).await;
                }
                // l'host potrebbe non aver ancora letto: ripetere non costa quasi niente
                sleep(Duration::from_secs(8)).await;
            }
        }
    };
    let look = async {
        // a ogni IP dell'host si va incontro una volta sola con sonda e spray
        let mut met: HashSet<Ipv4Addr> = HashSet::new();
        loop {
            let result = dht.lookup(me, true).await;
            let hosts = genuine(&result.peers, host_marker(&id));
            let hard = dht.seen_ports().len() >= 2;
            trace!("viewer: host trovato a {hosts:?}, nostro NAT simmetrico: {hard}");
            for (ip, ports) in hosts.into_iter().filter(|(_, p)| !p.is_empty()) {
                *found.lock().unwrap() = true;
                for p in &ports {
                    targets.add(SocketAddr::from((ip, *p)), None);
                }
                if !met.insert(ip) {
                    continue;
                }
                if let Some(range) = port_range(&ports) {
                    tokio::spawn(probe(socket.clone(), ip, range, p2p::hole(&id, Role::Viewer)));
                }
                if hard {
                    let addrs = ports.iter().map(|p| SocketAddr::from((ip, *p))).collect();
                    tokio::spawn(spray_viewer(id.clone(), addrs, wins.clone()));
                }
            }
            sleep(Duration::from_secs(6)).await;
        }
    };
    tokio::join!(post, look);
}

/// Viewer dietro NAT simmetrico: dal socket a cui l'host ha risposto si apre QUIC.
async fn spray_viewer(id: String, host: Vec<SocketAddr>, wins: mpsc::Sender<P2pStream>) {
    let Some((socket, from)) = spray(host, p2p::hole(&id, Role::Viewer), p2p::hole(&id, Role::Host)).await
    else {
        return;
    };
    trace!("viewer: spray riuscito verso {from}");
    let Ok(side) = side_from(socket, false) else { return };
    if let Ok(stream) = dial(side.endpoint, from).await {
        let _ = wins.send(stream).await;
    }
}

/// Prepara il codice di risposta con gli indirizzi di questo PC.
async fn publish_reply(attempt: u64, dht: Arc<Dht>, port: u16, v6_port: Option<u16>) {
    let local = || {
        let mut addrs: Vec<SocketAddr> = Vec::new();
        if let Some(ip) = local_ip(false) {
            addrs.push(SocketAddr::new(ip, port));
        }
        if let (Some(ip), Some(p)) = (local_ip(true), v6_port) {
            if matches!(ip, IpAddr::V6(v) if global_v6(v)) {
                addrs.push(SocketAddr::new(ip, p));
            }
        }
        addrs
    };
    // Subito un codice con gli indirizzi locali, poi quello con l'indirizzo pubblico
    set_reply(attempt, Some(encode_reply(&local())));
    dht.bootstrap().await;
    for _ in 0..10 {
        if let Some(external) = dht.external() {
            let mut addrs: Vec<SocketAddr> = vec![external.into()];
            addrs.extend(local().into_iter().filter(|a| *a != SocketAddr::from(external)));
            set_reply(attempt, Some(encode_reply(&addrs)));
            return;
        }
        sleep(Duration::from_millis(500)).await;
    }
}

async fn dial(endpoint: Endpoint, to: SocketAddr) -> io::Result<P2pStream> {
    let attempt = async {
        let connecting =
            endpoint.connect_with(p2p::client_config()?, to, "astrodesk").map_err(io::Error::other)?;
        let connection = connecting.await?;
        let (mut tx, mut rx) = connection.open_bi().await?;
        tx.write_all(WAN_TOKEN).await?;
        rx.read_exact(&mut [0u8; 1]).await.map_err(io::Error::other)?;
        Ok(P2pStream::new(connection, tx, rx))
    };
    timeout(Duration::from_secs(10), attempt).await.map_err(|_| io::Error::from(ErrorKind::TimedOut))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use astro_protocol::{handshake_host, handshake_viewer, Msg};
    use std::sync::mpsc as std_mpsc;

    #[test]
    fn codici_andata_e_ritorno() {
        let addrs: Vec<SocketAddr> = vec![
            "93.40.1.2:21118".parse().unwrap(),
            "192.168.1.20:21118".parse().unwrap(),
            "[2a01:4f8::1]:21118".parse().unwrap(),
        ];
        let code = encode_invite("012345678", &addrs).unwrap();
        assert!(code.starts_with("AD1-"));
        assert!(is_invite(&code));
        assert_eq!(parse_invite(&code), Some(Invite { id: "012345678".into(), addrs: addrs.clone() }));
        // minuscole, spazi e lettere confuse sono tollerati
        let messy = code.to_lowercase().replace('-', " ");
        let messy = format!("ad1-{}", &messy[4..]);
        assert_eq!(parse_invite(&messy).unwrap().addrs, addrs);
        let reply = encode_reply(&addrs[..2]);
        assert_eq!(parse_reply(&reply), Some(addrs[..2].to_vec()));
        assert_eq!(parse_invite(&reply), None);
        // un carattere sbagliato rompe il controllo
        let mut broken: Vec<char> = code.chars().collect();
        let i = broken.len() - 3;
        broken[i] = if broken[i] == 'A' { 'B' } else { 'A' };
        assert_eq!(parse_invite(&broken.into_iter().collect::<String>()), None);
        assert_eq!(parse_invite("123456789"), None);
    }

    #[test]
    fn bersagli_a_colpi() {
        let t = Targets::default();
        let a: SocketAddr = "1.2.3.4:5".parse().unwrap();
        let b: SocketAddr = "[::ffff:1.2.3.5]:5".parse().unwrap();
        t.add(a, Some(2));
        t.add(b, None);
        assert_eq!(t.tick().len(), 2);
        assert_eq!(t.tick().len(), 2);
        // `a` ha finito i colpi, `b` (scritto come IPv6 mappato) resta ed è normalizzato
        assert_eq!(t.tick(), vec!["1.2.3.5:5".parse::<SocketAddr>().unwrap()]);
    }

    #[test]
    fn solo_ip_con_marcatore() {
        let p = |s: &str| s.parse::<SocketAddrV4>().unwrap();
        let mark = host_marker("123456789");
        let peers = [p("1.1.1.1:5000"), p(&format!("1.1.1.1:{mark}")), p("1.1.1.1:5003"), p("2.2.2.2:22657")];
        assert_eq!(genuine(&peers, mark), vec![("1.1.1.1".parse().unwrap(), vec![5000, 5003])]);
        assert_ne!(host_marker("123456789"), host_marker("123456780"));
        assert_ne!(inbox_marker("123456789", 1), inbox_marker("123456789", 2));
    }

    #[test]
    fn intervallo_di_porte() {
        assert_eq!(port_range(&[53050]), None);
        assert_eq!(port_range(&[53050, 53113, 55930]), Some((52550, 56430)));
        // annunci vecchi molto lontani: si resta attorno alla mediana
        assert_eq!(port_range(&[2000, 53050, 53060, 63000]), Some((50560, 55560)));
        assert_eq!(port_range(&[1100, 1200]), Some((1024, 1700)));
    }

    #[test]
    fn indirizzi_pubblici() {
        assert!(public_v4("93.40.1.2".parse().unwrap()));
        assert!(!public_v4("100.70.1.2".parse().unwrap()));
        assert!(!public_v4("192.168.1.1".parse().unwrap()));
        assert!(global_v6("2a01:4f8::1".parse().unwrap()));
        assert!(!global_v6("fe80::1".parse().unwrap()));
        assert!(!global_v6("fd00::1".parse().unwrap()));
    }

    /// Host e viewer sulla stessa macchina, con un codice di invito: bussate, QUIC e SPAKE2.
    #[test]
    fn invito_in_locale() {
        let (tx, rx) = std_mpsc::channel();
        let tx = Mutex::new(tx);
        let on_stream: OnStream = Arc::new(move |s| {
            let _ = tx.lock().unwrap().send(s);
        });
        // porta a caso: la 21118 potrebbe essere di un AstroDesk acceso
        let beacon = Beacon::start("123456789", 0, false, on_stream).unwrap();
        let invite =
            Invite { id: "123456789".into(), addrs: vec![(Ipv4Addr::LOCALHOST, beacon.port).into()] };
        let host = std::thread::spawn(move || {
            let stream = rx.recv_timeout(Duration::from_secs(20)).unwrap();
            let (mut w, mut r, slot) = handshake_host(stream, &["segreta".into()]).unwrap();
            assert_eq!(slot, 0);
            assert!(matches!(r.recv().unwrap(), Msg::Chat(t) if t == "ciao"));
            w.send(&Msg::Chat("ricevuto".into())).unwrap();
        });
        let stream = dial_invite(&invite, Duration::from_secs(20)).unwrap();
        assert_eq!(astro_protocol::Stream::kind(&stream), "P2P");
        let (mut w, mut r) = handshake_viewer(stream, "segreta").unwrap();
        w.send(&Msg::Chat("ciao".into())).unwrap();
        assert!(matches!(r.recv().unwrap(), Msg::Chat(t) if t == "ricevuto"));
        host.join().unwrap();
        drop(beacon);
    }

    /// Un ID sbagliato non riceve risposta: il viewer rinuncia nei tempi.
    #[test]
    fn id_sbagliato_non_risponde() {
        let beacon = Beacon::start("123456789", 0, false, Arc::new(|_| {})).unwrap();
        let invite =
            Invite { id: "987654321".into(), addrs: vec![(Ipv4Addr::LOCALHOST, beacon.port).into()] };
        let started = std::time::Instant::now();
        assert!(dial_invite(&invite, Duration::from_secs(2)).is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// Prova completa sulla DHT pubblica (serve internet): `cargo test -p astrodesk wan -- --ignored`
    #[test]
    #[ignore]
    fn id_tramite_dht_pubblica() {
        let id = format!("{:09}", rand::random::<u32>() % 1_000_000_000);
        let (tx, rx) = std_mpsc::channel();
        let tx = Mutex::new(tx);
        // porta fissa: sulla stessa rete il viewer trova l'host in broadcast
        let beacon = Beacon::start(
            &id,
            astro_protocol::DIRECT_PORT,
            false,
            Arc::new(move |s| {
                let _ = tx.lock().unwrap().send(s);
            }),
        )
        .unwrap();
        let started = std::time::Instant::now();
        while !beacon.status().online {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "annuncio non riuscito: {:?}",
                beacon.status()
            );
            std::thread::sleep(Duration::from_millis(500));
        }
        println!("host online in {:?}, invito {}", started.elapsed(), beacon.status().invite);
        let started = std::time::Instant::now();
        let stream = dial_id(&id, DIAL_TIMEOUT).unwrap();
        println!("collegato in {:?} a {}", started.elapsed(), stream.peer_addr());
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
    }
}
