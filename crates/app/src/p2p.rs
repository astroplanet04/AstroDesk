//! Connessione diretta tra due PC dietro NAT: UDP hole punching e QUIC sullo stesso socket.
//!
//! Il relay fa solo incontrare i due lati; se la via diretta non si apre in tempo il chiamante
//! continua sul relay TCP. Il certificato TLS è usa e getta e NON viene verificato: chi si mette in
//! mezzo è comunque fermato dall'handshake SPAKE2 di astro-protocol, che gira sopra questo flusso.

use astro_protocol::Stream;
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{Connection, Endpoint, EndpointConfig, Incoming, RecvStream, SendStream, TransportConfig};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{ring, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use std::future::Future;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::runtime::Runtime;
use tokio::sync::{watch, Mutex as AsyncMutex};
use tokio::task::JoinSet;
use tokio::time::{interval, sleep, timeout};

/// Tempo consigliato per il tentativo diretto prima di ripiegare sul relay.
pub const PUNCH_TIMEOUT: Duration = Duration::from_secs(4);
const PUNCH_EVERY: Duration = Duration::from_millis(200);
const HOLE_EVERY: Duration = Duration::from_millis(100);
/// Molti NAT dimenticano una porta UDP ferma dopo 30 secondi.
const KEEP_ALIVE: Duration = Duration::from_secs(5);
/// Un PC spento di colpo non manda un RST come con il TCP: ce ne accorgiamo così.
const DEAD_AFTER: Duration = Duration::from_secs(15);
/// Dati in volo o in coda: di più ritarderebbe il video durante l'invio di un file.
const SEND_WINDOW: u64 = 1024 * 1024;
/// Dopo la chiusura, tempo massimo per consegnare ciò che era già stato scritto.
const LINGER: Duration = Duration::from_secs(10);
/// Connessioni in ingresso esaminate insieme mentre si aspetta il viewer.
const MAX_CANDIDATES: usize = 8;
/// Tentativi contemporanei: chi conosce l'ID può chiederne quanti vuole, senza password.
const MAX_ATTEMPTS: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// PC controllato: fa da server QUIC
    Host,
    /// chi controlla: fa da client QUIC
    Viewer,
}

pub(crate) fn runtime() -> io::Result<&'static Runtime> {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("p2p")
                .enable_all()
                .build()
                .ok()
        })
        .as_ref()
        .ok_or_else(|| io::Error::other("runtime di rete non disponibile"))
}

/// Apre la via diretta verso l'altro PC della sessione `sid`. Blocca al massimo per `timeout`.
/// Se il risultato serve a scegliere tra P2P e relay usare `upgrade`, che mette d'accordo i due lati.
pub fn punch(relay: SocketAddr, sid: &str, role: Role, timeout: Duration) -> io::Result<P2pStream> {
    runtime()?.block_on(open(relay, sid, role, timeout))
}

/// Prova a passare dal relay al P2P. Va chiamata da entrambi i lati, sulla connessione TCP appena
/// unita dal relay (dopo `OK <sid>` o `ACCEPT <sid>`) e prima dell'handshake.
/// Ogni lato scrive nel TCP un byte con il proprio esito: senza, uno potrebbe usare il P2P mentre
/// l'altro è già tornato sul relay. `None` = si continua su `tcp`, che resta utilizzabile.
/// Con `sid` assente non si tenta e l'altro lato lo sa subito.
pub fn upgrade(
    tcp: &TcpStream,
    sid: Option<&str>,
    role: Role,
    timeout: Duration,
) -> io::Result<Option<P2pStream>> {
    static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);
    let relay = tcp.peer_addr()?;
    tcp.set_nonblocking(true)?;
    let sid = sid.filter(|_| ATTEMPTS.load(Ordering::SeqCst) < MAX_ATTEMPTS);
    ATTEMPTS.fetch_add(1, Ordering::SeqCst);
    let direct = match (sid, runtime()) {
        (Some(sid), Ok(rt)) => rt.block_on(async {
            tokio::select! {
                stream = open(relay, sid, role, timeout) => stream.ok(),
                () = given_up(tcp) => None,
            }
        }),
        _ => None,
    };
    ATTEMPTS.fetch_sub(1, Ordering::SeqCst);
    tcp.set_nonblocking(false)?;
    tcp.set_read_timeout(Some(timeout + Duration::from_secs(10)))?;

    let mut tcp = tcp;
    let mut other = [0u8; 1];
    // Un viewer di una versione precedente comincia subito l'handshake ("ADSK..."): lo lasciamo intatto
    if direct.is_none() && peeked(tcp).is_some_and(|b| b > 1) {
        return Ok(None);
    }
    tcp.write_all(&[direct.is_some() as u8])?;
    if tcp.peek(&mut other)? == 1 && other[0] > 1 {
        return Ok(None);
    }
    tcp.read_exact(&mut other)?;
    Ok(direct.filter(|_| other[0] == 1))
}

/// Byte già arrivato, senza consumarlo e senza aspettare.
fn peeked(tcp: &TcpStream) -> Option<u8> {
    let mut b = [0u8; 1];
    tcp.set_nonblocking(true).ok()?;
    let n = tcp.peek(&mut b);
    tcp.set_nonblocking(false).ok()?;
    matches!(n, Ok(1)).then_some(b[0])
}

/// Finisce quando è inutile insistere: l'altro lato ha rinunciato o il TCP è caduto.
async fn given_up(tcp: &TcpStream) {
    let mut b = [0u8; 1];
    loop {
        match tcp.peek(&mut b) {
            Ok(1) if b[0] == 1 => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            _ => return,
        }
        sleep(Duration::from_millis(50)).await;
    }
}

async fn open(relay: SocketAddr, sid: &str, role: Role, limit: Duration) -> io::Result<P2pStream> {
    if !(1..=36).contains(&sid.len()) || !sid.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(io::Error::new(ErrorKind::InvalidInput, "sessione non valida"));
    }
    let attempt = async {
        let any: IpAddr =
            if relay.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { Ipv6Addr::UNSPECIFIED.into() };
        let socket = UdpSocket::bind((any, 0)).await?;
        let peer = find_peer(&socket, relay, sid, role).await?;
        let peer = meet(&socket, peer, sid, role).await;
        connect(socket.into_std()?, peer, sid, role).await
    };
    let late = || io::Error::new(ErrorKind::TimedOut, "connessione diretta non riuscita in tempo");
    timeout(limit, attempt).await.map_err(|_| late())?
}

/// Chiede al relay l'indirizzo pubblico dell'altro lato.
async fn find_peer(socket: &UdpSocket, relay: SocketAddr, sid: &str, role: Role) -> io::Result<SocketAddr> {
    let request = format!("PUNCH {sid} {}", if role == Role::Host { 'h' } else { 'v' });
    let mut tick = interval(PUNCH_EVERY);
    let mut buf = [0u8; 1500];
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let _ = socket.send_to(request.as_bytes(), relay).await;
            }
            (data, from) = receive(socket, &mut buf) => {
                if from != relay {
                    continue;
                }
                let peer = std::str::from_utf8(data).ok().and_then(|t| t.strip_prefix("PEER "));
                let Some(peer) = peer.and_then(|a| a.parse::<SocketAddr>().ok()) else { continue };
                if peer.is_ipv4() != relay.is_ipv4() {
                    return Err(io::Error::new(ErrorKind::Unsupported, "un PC usa IPv4 e l'altro IPv6"));
                }
                return Ok(peer);
            }
        }
    }
}

/// Prossimo datagramma. Gli errori sono transitori (es. ICMP "porta chiusa" su Windows).
async fn receive<'a>(socket: &UdpSocket, buf: &'a mut [u8]) -> (&'a [u8], SocketAddr) {
    loop {
        match socket.recv_from(buf).await {
            Ok((n, from)) => return (&buf[..n], from),
            Err(_) => sleep(Duration::from_millis(5)).await,
        }
    }
}

/// Pacchetto che apre il NAT. Il primo byte a zero non è QUIC valido, quindi quinn lo scarta.
pub(crate) fn hole(sid: &str, role: Role) -> Vec<u8> {
    let mut p = vec![0, b'A', b'D', b'S', b'K', if role == Role::Host { b'h' } else { b'v' }];
    p.extend_from_slice(sid.as_bytes());
    p
}

/// Bussa all'altro lato finché non lo sente. L'indirizzo da cui arriva vale più di quello dato dal
/// relay: un NAT simmetrico usa una porta diversa per ogni destinazione.
async fn meet(socket: &UdpSocket, peer: SocketAddr, sid: &str, role: Role) -> SocketAddr {
    let mine = hole(sid, role);
    let expected = hole(sid, if role == Role::Host { Role::Viewer } else { Role::Host });
    let mut tick = interval(HOLE_EVERY);
    let mut buf = [0u8; 1500];
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let _ = socket.send_to(&mine, peer).await;
            }
            (data, from) = receive(socket, &mut buf) => {
                if data == expected {
                    return from;
                }
            }
        }
    }
}

/// Apre QUIC sullo stesso socket. Intanto si continua a bussare: l'altro lato potrebbe non averci
/// ancora sentito.
async fn connect(
    socket: std::net::UdpSocket,
    peer: SocketAddr,
    sid: &str,
    role: Role,
) -> io::Result<P2pStream> {
    let knock = socket.try_clone()?;
    let mut config = EndpointConfig::default();
    config.grease_quic_bit(false);
    let server = if role == Role::Host { Some(server_config()?) } else { None };
    let endpoint = Endpoint::new(config, server, socket, Arc::new(quinn::TokioRuntime))?;
    let link = async {
        match role {
            Role::Host => accept(&endpoint, sid).await,
            Role::Viewer => dial(&endpoint, peer, sid).await,
        }
    };
    tokio::pin!(link);
    let mine = hole(sid, role);
    let mut tick = interval(HOLE_EVERY);
    loop {
        tokio::select! {
            stream = &mut link => return stream,
            _ = tick.tick() => {
                let _ = knock.send_to(&mine, peer);
            }
        }
    }
}

async fn dial(endpoint: &Endpoint, peer: SocketAddr, sid: &str) -> io::Result<P2pStream> {
    let connecting = endpoint.connect_with(client_config()?, peer, "astrodesk").map_err(io::Error::other)?;
    let connection = connecting.await?;
    let (mut tx, mut rx) = connection.open_bi().await?;
    // Il sid dice all'host che siamo il viewer atteso; la risposta che il flusso è pronto
    tx.write_all(sid.as_bytes()).await?;
    rx.read_exact(&mut [0u8; 1]).await.map_err(io::Error::other)?;
    Ok(P2pStream::new(connection, tx, rx))
}

/// Aspetta il viewer giusto: sulla porta aperta potrebbe bussare chiunque.
async fn accept(endpoint: &Endpoint, sid: &str) -> io::Result<P2pStream> {
    let mut candidates = JoinSet::new();
    loop {
        tokio::select! {
            incoming = endpoint.accept(), if candidates.len() < MAX_CANDIDATES => {
                let Some(incoming) = incoming else { return Err(ErrorKind::NotConnected.into()) };
                candidates.spawn(welcome(incoming, sid.to_string()));
            }
            Some(done) = candidates.join_next() => {
                if let Ok(Ok(stream)) = done {
                    endpoint.set_server_config(None);
                    return Ok(stream);
                }
            }
        }
    }
}

async fn welcome(incoming: Incoming, sid: String) -> io::Result<P2pStream> {
    let connection = incoming.accept()?.await?;
    let (mut tx, mut rx) = connection.accept_bi().await?;
    let mut got = vec![0u8; sid.len()];
    rx.read_exact(&mut got).await.map_err(io::Error::other)?;
    if got != sid.as_bytes() {
        return Err(ErrorKind::PermissionDenied.into());
    }
    tx.write_all(&[1]).await?;
    Ok(P2pStream::new(connection, tx, rx))
}

fn transport() -> Arc<TransportConfig> {
    let mut t = TransportConfig::default();
    t.max_concurrent_bidi_streams(1u32.into())
        .max_concurrent_uni_streams(0u32.into())
        .keep_alive_interval(Some(KEEP_ALIVE))
        .max_idle_timeout(Some(DEAD_AFTER.try_into().expect("durata valida")))
        .send_window(SEND_WINDOW)
        // Con il valore normale (333 ms) un primo pacchetto perso costa un secondo
        .initial_rtt(Duration::from_millis(100));
    Arc::new(t)
}

/// rustls segna `ring` come superato perché non resiste ai computer quantistici. Qui non cambia
/// niente: la riservatezza dipende dalla cifratura di astro-protocol, non da questo TLS.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

pub(crate) fn server_config() -> io::Result<quinn::ServerConfig> {
    let made = rcgen::generate_simple_self_signed(vec!["astrodesk".into()]).map_err(io::Error::other)?;
    let key = PrivatePkcs8KeyDer::from(made.key_pair.serialize_der());
    let tls = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key.into())
        .map_err(io::Error::other)?;
    let tls = QuicServerConfig::try_from(tls).map_err(io::Error::other)?;
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(tls));
    config.transport_config(transport());
    Ok(config)
}

pub(crate) fn client_config() -> io::Result<quinn::ClientConfig> {
    let provider = provider();
    let tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCertificate(provider)))
        .with_no_client_auth();
    let tls = QuicClientConfig::try_from(tls).map_err(io::Error::other)?;
    let mut config = quinn::ClientConfig::new(Arc::new(tls));
    config.transport_config(transport());
    Ok(config)
}

/// Accetta qualsiasi certificato: l'host ne crea uno nuovo ogni volta e nessuno può garantirlo.
/// L'identità la prova SPAKE2 con la password, e i dati sono cifrati di nuovo con quella chiave:
/// un intermediario qui vedrebbe le stesse cose che vede il relay.
#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("QUIC usa solo TLS 1.3".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

struct Inner {
    connection: Connection,
    tx: AsyncMutex<SendStream>,
    rx: AsyncMutex<RecvStream>,
    /// diventa vero alla chiusura e sblocca chi legge o scrive
    closed: watch::Sender<bool>,
    /// lettura, scrittura
    timeouts: Mutex<(Option<Duration>, Option<Duration>)>,
}

impl Inner {
    /// Esegue un'operazione bloccando il thread, fino al timeout o alla chiusura.
    /// `None` = flusso chiuso da questo lato.
    fn wait<T>(
        &self,
        limit: Option<Duration>,
        work: impl Future<Output = io::Result<T>>,
    ) -> io::Result<Option<T>> {
        let mut closed = self.closed.subscribe();
        runtime()?.block_on(async {
            let limited = async {
                match limit {
                    Some(d) => timeout(d, work).await.unwrap_or_else(|_| Err(ErrorKind::TimedOut.into())),
                    None => work.await,
                }
            };
            tokio::select! {
                biased;
                _ = closed.wait_for(|c| *c) => Ok(None),
                done = limited => done.map(Some),
            }
        })
    }

    /// Come il TCP: chi legge si sblocca subito, i dati già scritti vengono comunque consegnati.
    fn close(self: &Arc<Self>) {
        if self.closed.send_replace(true) {
            return;
        }
        let Ok(rt) = runtime() else { return };
        let me = self.clone();
        rt.spawn(async move {
            let deliver = async {
                let _ = me.rx.lock().await.stop(0u32.into());
                let mut tx = me.tx.lock().await;
                let _ = tx.finish();
                let _ = tx.stopped().await;
            };
            let _ = timeout(LINGER, deliver).await;
            // Chiudere subito butterebbe via i dati non ancora confermati
            me.connection.close(0u32.into(), b"");
        });
    }
}

/// Chiude la connessione quando sparisce l'ultima copia del flusso.
struct Owner(Arc<Inner>);

impl Drop for Owner {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Flusso QUIC con la stessa interfaccia bloccante di un TcpStream. Le copie condividono tutto.
/// Non usarlo dentro codice async: blocca il thread.
#[derive(Clone)]
pub struct P2pStream(Arc<Owner>);

impl P2pStream {
    pub(crate) fn new(connection: Connection, tx: SendStream, rx: RecvStream) -> Self {
        Self(Arc::new(Owner(Arc::new(Inner {
            connection,
            tx: AsyncMutex::new(tx),
            rx: AsyncMutex::new(rx),
            closed: watch::Sender::new(false),
            timeouts: Mutex::default(),
        }))))
    }

    fn inner(&self) -> &Arc<Inner> {
        &self.0 .0
    }

    /// Indirizzo pubblico dell'altro PC.
    pub fn peer_addr(&self) -> SocketAddr {
        self.inner().connection.remote_address()
    }
}

impl Read for P2pStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let io = self.inner();
        let limit = io.timeouts.lock().unwrap().0;
        let read = io.wait(limit, async { Ok(io.rx.lock().await.read(buf).await?) })?;
        Ok(read.flatten().unwrap_or(0))
    }
}

impl Write for P2pStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let io = self.inner();
        let limit = io.timeouts.lock().unwrap().1;
        let written = io.wait(limit, async { Ok(io.tx.lock().await.write(buf).await?) })?;
        written.ok_or_else(|| ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Stream for P2pStream {
    fn try_clone_box(&self) -> io::Result<Box<dyn Stream>> {
        Ok(Box::new(self.clone()))
    }

    fn shutdown(&self) {
        self.inner().close();
    }

    fn set_timeouts(&self, read: Option<Duration>, write: Option<Duration>) -> io::Result<()> {
        if [read, write].contains(&Some(Duration::ZERO)) {
            return Err(io::Error::new(ErrorKind::InvalidInput, "timeout nullo"));
        }
        *self.inner().timeouts.lock().unwrap() = (read, write);
        Ok(())
    }

    fn kind(&self) -> &'static str {
        "P2P"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use astro_protocol::{
        handshake_host, handshake_viewer, read_line, write_line, Msg, SecureReader, SecureWriter,
    };
    use std::net::TcpListener;
    use std::thread;
    use std::time::Instant;

    const LIMIT: Duration = Duration::from_secs(10);
    const PASSWORD: &str = "segreta";

    fn relay() -> SocketAddr {
        relay_on("127.0.0.1:0").unwrap()
    }

    fn relay_on(bind: &str) -> io::Result<SocketAddr> {
        // La porta scelta dal sistema per il TCP deve essere libera anche in UDP
        let listener = loop {
            let l = TcpListener::bind(bind)?;
            if std::net::UdpSocket::bind(l.local_addr().unwrap()).is_ok() {
                break l;
            }
        };
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || astro_relay::serve(listener, None));
        Ok(addr)
    }

    /// Le due connessioni TCP unite dal relay (host, viewer) e il loro sid.
    fn session(relay: SocketAddr, id: &str) -> (TcpStream, TcpStream, String) {
        let ask = |line: &str| {
            let mut s = TcpStream::connect(relay).unwrap();
            s.set_read_timeout(Some(LIMIT)).unwrap();
            write_line(&mut s, line).unwrap();
            s
        };
        let mut control = ask(&format!("HOST {id} token"));
        assert_eq!(read_line(&mut control).unwrap(), "OK");
        let mut viewer = ask(&format!("CONNECT {id}"));
        let sid = read_line(&mut control).unwrap().strip_prefix("SESSION ").unwrap().to_string();
        let host = ask(&format!("ACCEPT {sid}"));
        assert_eq!(read_line(&mut viewer).unwrap(), format!("OK {sid}"));
        (host, viewer, sid)
    }

    /// Host e viewer collegati direttamente. Le connessioni TCP tengono aperta la sessione nel relay.
    fn direct(relay: SocketAddr, id: &str) -> (P2pStream, P2pStream) {
        let (_host, _viewer, sid) = session(relay, id);
        let s = sid.clone();
        let host = thread::spawn(move || punch(relay, &s, Role::Host, LIMIT).unwrap());
        let viewer = punch(relay, &sid, Role::Viewer, LIMIT).unwrap();
        (host.join().unwrap(), viewer)
    }

    type Channel = (SecureWriter, SecureReader);

    fn secure(host: impl Stream + 'static, viewer: impl Stream + 'static) -> (Channel, Channel) {
        let host = thread::spawn(move || handshake_host(host, &[PASSWORD.into()]).unwrap());
        let viewer = handshake_viewer(viewer, PASSWORD).unwrap();
        let (w, r, _) = host.join().unwrap();
        ((w, r), viewer)
    }

    fn noise(len: usize, mut x: u32) -> Vec<u8> {
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        };
        (0..len).map(|_| next()).collect()
    }

    fn chunk(msg: Msg) -> Vec<u8> {
        if let Msg::FileChunk(d) = msg {
            d
        } else {
            panic!("messaggio inatteso: {msg:?}")
        }
    }

    #[test]
    fn sessione_cifrata_con_messaggi_grandi() {
        let (host, viewer) = direct(relay(), "100000001");
        assert_eq!(host.kind(), "P2P");
        let ((mut hw, mut hr), (mut vw, mut vr)) = secure(host, viewer);
        vw.send(&Msg::Ping(7)).unwrap();
        assert!(matches!(hr.recv().unwrap(), Msg::Ping(7)));
        // 5 MB in entrambe le direzioni nello stesso momento
        let (a, b) = (noise(5_000_000, 1), noise(5_000_000, 2));
        let (a2, b2) = (a.clone(), b.clone());
        let send_a = thread::spawn(move || hw.send(&Msg::FileChunk(a2)).map(|()| hw).unwrap());
        let send_b = thread::spawn(move || vw.send(&Msg::FileChunk(b2)).map(|()| vw).unwrap());
        let read_b = thread::spawn(move || (chunk(hr.recv().unwrap()), hr));
        assert!(chunk(vr.recv().unwrap()) == a);
        let (got, mut hr) = read_b.join().unwrap();
        assert!(got == b);
        // Tanti messaggi piccoli, in ordine
        let (_hw, mut vw) = (send_a.join().unwrap(), send_b.join().unwrap());
        let many = thread::spawn(move || {
            (0..2000).for_each(|i| vw.send(&Msg::Ping(i)).unwrap());
            vw
        });
        for i in 0..2000 {
            assert!(matches!(hr.recv().unwrap(), Msg::Ping(n) if n == i));
        }
        many.join().unwrap();
    }

    #[test]
    fn anche_con_ipv6() {
        // Alcune macchine di prova non hanno IPv6
        let Ok(relay) = relay_on("[::1]:0") else { return };
        let (mut host, mut viewer) = direct(relay, "100000010");
        host.write_all(b"ciao").unwrap();
        let mut four = [0; 4];
        viewer.read_exact(&mut four).unwrap();
        assert_eq!(&four, b"ciao");
        assert!(viewer.peer_addr().is_ipv6());
    }

    #[test]
    fn peer_assente() {
        let relay = relay();
        let (_host, _viewer, sid) = session(relay, "100000002");
        for role in [Role::Host, Role::Viewer] {
            let start = Instant::now();
            let e = punch(relay, &sid, role, Duration::from_millis(700)).err().unwrap();
            assert_eq!(e.kind(), ErrorKind::TimedOut);
            assert!((600..2000).contains(&start.elapsed().as_millis()));
        }
        assert_eq!(
            punch(relay, "non valida", Role::Host, LIMIT).err().unwrap().kind(),
            ErrorKind::InvalidInput
        );
    }

    #[test]
    fn relay_senza_udp() {
        let tcp_only = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let e = punch(tcp_only, "abc", Role::Viewer, Duration::from_millis(500)).err().unwrap();
        assert_eq!(e.kind(), ErrorKind::TimedOut);
    }

    #[test]
    fn password_errata_arriva_prima_della_chiusura() {
        // L'host scrive l'esito e butta subito il flusso: il viewer deve riceverlo comunque
        let relay = relay();
        for _ in 0..10 {
            let (host, viewer) = direct(relay, "100000003");
            let host = thread::spawn(move || handshake_host(host, &["altra".into()]).is_err());
            let e = handshake_viewer(viewer, PASSWORD).err().unwrap();
            assert_eq!(e.to_string(), "Password errata");
            assert!(host.join().unwrap());
        }
    }

    #[test]
    fn chiusura_e_dati_in_coda() {
        let (mut host, mut viewer) = direct(relay(), "100000004");
        let data = noise(900_000, 3);
        host.write_all(&data).unwrap();
        host.shutdown();
        assert_eq!(host.write(b"x").unwrap_err().kind(), ErrorKind::BrokenPipe);
        assert_eq!(host.read(&mut [0; 4]).unwrap(), 0);
        thread::sleep(Duration::from_millis(500));
        let mut got = Vec::new();
        viewer.read_to_end(&mut got).unwrap();
        assert!(got == data);
        // Dall'altro lato la scrittura fallisce, non resta appesa
        let start = Instant::now();
        while viewer.write(&[0; 1000]).is_ok() {
            assert!(start.elapsed() < LIMIT);
        }
    }

    #[test]
    fn timeout_e_sblocco_tra_copie() {
        let (mut host, mut viewer) = direct(relay(), "100000005");
        let copy = viewer.try_clone_box().unwrap();
        // I timeout valgono per tutte le copie, come sui socket
        copy.set_timeouts(Some(Duration::from_millis(200)), Some(Duration::from_millis(200))).unwrap();
        assert!(copy.set_timeouts(Some(Duration::ZERO), None).is_err());
        let start = Instant::now();
        assert_eq!(viewer.read(&mut [0; 1]).unwrap_err().kind(), ErrorKind::TimedOut);
        assert!((150..1500).contains(&start.elapsed().as_millis()));
        // Nessuno legge: la finestra si riempie e scatta il timeout di scrittura
        assert_eq!(viewer.write_all(&vec![1; 20_000_000]).unwrap_err().kind(), ErrorKind::TimedOut);
        // Dopo un timeout il flusso funziona ancora
        host.write_all(b"ciao").unwrap();
        let mut four = [0; 4];
        viewer.read_exact(&mut four).unwrap();
        assert_eq!(&four, b"ciao");
        // Senza timeout, la chiusura da una copia sblocca chi legge
        copy.set_timeouts(None, None).unwrap();
        let reader = thread::spawn(move || viewer.read(&mut [0; 1]));
        thread::sleep(Duration::from_millis(200));
        copy.shutdown();
        assert_eq!(reader.join().unwrap().unwrap(), 0);
    }

    #[test]
    fn sessioni_contemporanee() {
        let relay = relay();
        let all: Vec<_> = (0..8u32)
            .map(|n| {
                thread::spawn(move || {
                    let (host, viewer) = direct(relay, &format!("20000000{n}"));
                    let ((mut hw, _hr), (_vw, mut vr)) = secure(host, viewer);
                    let data = noise(500_000, n + 1);
                    let copy = data.clone();
                    let send = thread::spawn(move || hw.send(&Msg::FileChunk(copy)).map(|()| hw).unwrap());
                    assert!(chunk(vr.recv().unwrap()) == data);
                    send.join().unwrap();
                })
            })
            .collect();
        all.into_iter().for_each(|t| t.join().unwrap());
    }

    /// Chiama `upgrade` dai due lati e ritorna i risultati con le connessioni TCP.
    fn both(id: &str, host_tries: bool, viewer_tries: bool) -> [(TcpStream, Option<P2pStream>); 2] {
        let (host, viewer, sid) = session(relay(), id);
        let s = sid.clone();
        let host = thread::spawn(move || {
            let r = upgrade(&host, host_tries.then_some(&s), Role::Host, LIMIT).unwrap();
            (host, r)
        });
        let r = upgrade(&viewer, viewer_tries.then_some(&sid), Role::Viewer, LIMIT).unwrap();
        [host.join().unwrap(), (viewer, r)]
    }

    #[test]
    fn upgrade_al_p2p() {
        let [(_, host), (_, viewer)] = both("100000006", true, true);
        let ((mut hw, _hr), (_vw, mut vr)) = secure(host.unwrap(), viewer.unwrap());
        hw.send(&Msg::Ping(1)).unwrap();
        assert!(matches!(vr.recv().unwrap(), Msg::Ping(1)));
        assert_eq!(hw.kind(), "P2P");
    }

    #[test]
    fn upgrade_ripiega_sul_relay() {
        for (host_tries, viewer_tries) in [(true, false), (false, true), (false, false)] {
            let start = Instant::now();
            let [(host, a), (viewer, b)] = both("100000007", host_tries, viewer_tries);
            assert!(a.is_none() && b.is_none());
            assert!(start.elapsed() < LIMIT / 2, "chi non può provare lo dice subito all'altro");
            let ((mut hw, _hr), (_vw, mut vr)) = secure(host, viewer);
            hw.send(&Msg::Ping(1)).unwrap();
            assert!(matches!(vr.recv().unwrap(), Msg::Ping(1)));
        }
    }

    #[test]
    fn upgrade_con_viewer_vecchio_o_sparito() {
        // Un viewer di prima comincia subito l'handshake: i suoi byte devono restare nel TCP
        let (host, mut viewer, sid) = session(relay(), "100000008");
        viewer.write_all(b"ADSK2").unwrap();
        assert!(upgrade(&host, Some(&sid), Role::Host, LIMIT).unwrap().is_none());
        let mut first = [0; 5];
        (&host).read_exact(&mut first).unwrap();
        assert_eq!(&first, b"ADSK2");
        viewer.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        assert!(viewer.read(&mut [0; 1]).is_err(), "l'host non deve avergli scritto niente");

        let (host, viewer, sid) = session(relay(), "100000009");
        drop(viewer);
        let start = Instant::now();
        assert!(upgrade(&host, Some(&sid), Role::Host, LIMIT).is_err());
        assert!(start.elapsed() < LIMIT / 2);
    }

    #[test]
    fn porta_cambiata_dal_nat() {
        // Il relay ha indicato una porta, ma i pacchetti dell'altro lato arrivano da un'altra
        runtime().unwrap().block_on(async {
            let local = |port| SocketAddr::from(([127, 0, 0, 1], port));
            let me = UdpSocket::bind(local(0)).await.unwrap();
            let (wrong, real) =
                (UdpSocket::bind(local(0)).await.unwrap(), UdpSocket::bind(local(0)).await.unwrap());
            let to = me.local_addr().unwrap();
            // Sessione sbagliata, ruolo sbagliato, spazzatura: ignorati
            wrong.send_to(&hole("altra", Role::Viewer), to).await.unwrap();
            wrong.send_to(&hole("sid", Role::Host), to).await.unwrap();
            wrong.send_to(b"", to).await.unwrap();
            real.send_to(&hole("sid", Role::Viewer), to).await.unwrap();
            let found = timeout(LIMIT, meet(&me, wrong.local_addr().unwrap(), "sid", Role::Host)).await;
            assert_eq!(found.unwrap(), real.local_addr().unwrap());
        });
    }

    #[test]
    fn intruso_sulla_porta_dell_host() {
        // Chi trova la porta aperta ma non conosce il sid non deve togliere il posto al viewer
        runtime().unwrap().block_on(async {
            let bind = || std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            let (host, viewer, stranger) = (bind(), bind(), bind());
            [&host, &viewer, &stranger].into_iter().for_each(|s| s.set_nonblocking(true).unwrap());
            let (to, back) = (host.local_addr().unwrap(), viewer.local_addr().unwrap());
            let host = tokio::spawn(connect(host, back, "giusto", Role::Host));
            let bad = timeout(LIMIT, connect(stranger, to, "errato", Role::Viewer)).await.unwrap();
            assert!(bad.is_err());
            let good = timeout(LIMIT, connect(viewer, to, "giusto", Role::Viewer)).await.unwrap().unwrap();
            assert_eq!(good.peer_addr(), to);
            assert_eq!(host.await.unwrap().unwrap().peer_addr(), back);
        });
    }
}
