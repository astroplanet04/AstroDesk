//! Client minimo della DHT pubblica di BitTorrent (BEP 5), usata come punto d'incontro senza un
//! server nostro. Ogni PC controllato si annuncia sotto un hash del proprio ID; chi vuole
//! collegarsi lo cerca e lascia a sua volta il proprio indirizzo in una "casella" che l'host legge.
//!
//! Siamo un nodo in sola lettura (BEP 43, `ro`): facciamo domande ma non rispondiamo a quelle
//! degli altri, così nessuno ci inserisce nelle proprie tabelle e il traffico resta minimo.
//! Il socket è condiviso con QUIC: i pacchetti arrivano già separati dal multiplexer (vedi `wan`).

use rand::Rng;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::{timeout, Instant};

pub type Id = [u8; 20];

/// Nodi noti della rete: servono solo a entrare la prima volta.
const BOOTSTRAP: &[&str] = &[
    "router.bittorrent.com:6881",
    "dht.transmissionbt.com:6881",
    "router.utorrent.com:6881",
    "dht.libtorrent.org:25401",
    "dht.aelitis.com:6881",
];
/// Nodi più vicini che conservano un annuncio.
const K: usize = 8;
/// Domande in volo durante una ricerca.
const ALPHA: usize = 6;
const QUERY_TIMEOUT: Duration = Duration::from_millis(1500);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_QUERIES: usize = 120;
const MAX_KNOWN: usize = 300;
const MAX_DEPTH: usize = 16;

// ---------------------------------------------------------------------------------------------
// Bencode

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Int(i64),
    Bytes(Vec<u8>),
    List(Vec<Value>),
    Dict(BTreeMap<Vec<u8>, Value>),
}

type Dict = BTreeMap<Vec<u8>, Value>;

impl Value {
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Value::Int(i) => out.extend_from_slice(format!("i{i}e").as_bytes()),
            Value::Bytes(b) => {
                out.extend_from_slice(format!("{}:", b.len()).as_bytes());
                out.extend_from_slice(b);
            }
            Value::List(l) => {
                out.push(b'l');
                l.iter().for_each(|v| v.encode(out));
                out.push(b'e');
            }
            // BTreeMap tiene già le chiavi in ordine, come vuole il formato
            Value::Dict(d) => {
                out.push(b'd');
                for (k, v) in d {
                    Value::Bytes(k.clone()).encode(out);
                    v.encode(out);
                }
                out.push(b'e');
            }
        }
    }

    /// Decodifica un messaggio intero: avanzi in coda lo rendono non valido.
    pub fn decode(data: &[u8]) -> Option<Value> {
        let (v, used) = parse(data, 0, 0)?;
        (used == data.len()).then_some(v)
    }

    fn bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Bytes(b) => Some(b),
            _ => None,
        }
    }

    fn dict(&self) -> Option<&Dict> {
        match self {
            Value::Dict(d) => Some(d),
            _ => None,
        }
    }
}

fn parse(data: &[u8], pos: usize, depth: usize) -> Option<(Value, usize)> {
    if depth > MAX_DEPTH {
        return None;
    }
    match *data.get(pos)? {
        b'i' => {
            let end = pos + 1 + data[pos + 1..].iter().position(|&b| b == b'e')?;
            let n = std::str::from_utf8(&data[pos + 1..end]).ok()?.parse().ok()?;
            Some((Value::Int(n), end + 1))
        }
        b'l' => {
            let (mut list, mut at) = (Vec::new(), pos + 1);
            while *data.get(at)? != b'e' {
                let (v, next) = parse(data, at, depth + 1)?;
                list.push(v);
                at = next;
            }
            Some((Value::List(list), at + 1))
        }
        b'd' => {
            let (mut dict, mut at) = (BTreeMap::new(), pos + 1);
            while *data.get(at)? != b'e' {
                let (Value::Bytes(k), next) = parse(data, at, depth + 1)? else { return None };
                let (v, next) = parse(data, next, depth + 1)?;
                dict.insert(k, v);
                at = next;
            }
            Some((Value::Dict(dict), at + 1))
        }
        b'0'..=b'9' => {
            let colon = pos + data[pos..].iter().position(|&b| b == b':')?;
            let len: usize = std::str::from_utf8(&data[pos..colon]).ok()?.parse().ok()?;
            let start = colon + 1;
            let end = start.checked_add(len)?;
            Some((Value::Bytes(data.get(start..end)?.to_vec()), end))
        }
        _ => None,
    }
}

/// Vero se il datagramma è un messaggio KRPC: un dizionario bencode con la chiave `y`.
/// Un pacchetto QUIC non decodifica mai per intero come bencode valido.
pub fn is_krpc(data: &[u8]) -> bool {
    data.first() == Some(&b'd')
        && Value::decode(data).as_ref().and_then(Value::dict).is_some_and(|d| d.contains_key(&b"y"[..]))
}

// ---------------------------------------------------------------------------------------------
// Chiavi

/// Hash di 20 byte (SHA-256 troncato: ai nodi della DHT basta che siano 20 byte).
pub fn key(parts: &[&[u8]]) -> Id {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    let mut id = [0u8; 20];
    id.copy_from_slice(&h.finalize()[..20]);
    id
}

fn distance(a: &Id, b: &Id) -> Id {
    let mut d = [0u8; 20];
    for i in 0..20 {
        d[i] = a[i] ^ b[i];
    }
    d
}

#[cfg(test)]
fn compact(addr: SocketAddrV4) -> Vec<u8> {
    let mut v = addr.ip().octets().to_vec();
    v.extend_from_slice(&addr.port().to_be_bytes());
    v
}

fn uncompact(b: &[u8]) -> Option<SocketAddrV4> {
    if b.len() != 6 {
        return None;
    }
    let addr = SocketAddrV4::new(Ipv4Addr::new(b[0], b[1], b[2], b[3]), u16::from_be_bytes([b[4], b[5]]));
    (addr.port() != 0 && !addr.ip().is_unspecified() && !addr.ip().is_broadcast()).then_some(addr)
}

// ---------------------------------------------------------------------------------------------
// Client

#[derive(Clone, Copy, Debug)]
pub struct Node {
    pub id: Id,
    pub addr: SocketAddrV4,
}

/// Risultato di una ricerca: peer annunciati e nodi più vicini, con il token per annunciarsi.
#[derive(Default, Debug)]
pub struct Lookup {
    pub peers: Vec<SocketAddrV4>,
    pub closest: Vec<(Node, Vec<u8>)>,
}

pub struct Dht {
    socket: Arc<UdpSocket>,
    id: Id,
    pending: Mutex<HashMap<u32, oneshot::Sender<Dict>>>,
    next_tid: AtomicU32,
    /// nodi che hanno risposto di recente, i più nuovi in fondo
    known: Mutex<Vec<Node>>,
    /// nodo che ha risposto -> nostro indirizzo pubblico visto da lui (BEP 42)
    votes: Mutex<HashMap<SocketAddrV4, SocketAddrV4>>,
}

impl Dht {
    /// `incoming` riceve i messaggi KRPC arrivati sul socket.
    pub fn new(socket: Arc<UdpSocket>, incoming: mpsc::Receiver<(Vec<u8>, SocketAddr)>) -> Arc<Self> {
        let dht = Arc::new(Self {
            socket,
            id: rand::thread_rng().gen(),
            pending: Mutex::default(),
            next_tid: AtomicU32::new(rand::thread_rng().gen()),
            known: Mutex::default(),
            votes: Mutex::default(),
        });
        tokio::spawn(dispatch(Arc::downgrade(&dht), incoming));
        dht
    }

    /// Nodi noti in questo momento.
    pub fn known(&self) -> usize {
        self.known.lock().unwrap().len()
    }

    /// Indirizzo pubblico più votato dai nodi che ci hanno risposto.
    pub fn external(&self) -> Option<SocketAddrV4> {
        let votes = self.votes.lock().unwrap();
        let mut count: HashMap<SocketAddrV4, usize> = HashMap::new();
        for a in votes.values() {
            *count.entry(*a).or_default() += 1;
        }
        count.into_iter().max_by_key(|(_, n)| *n).map(|(a, _)| a)
    }

    /// Porte con cui i nodi ci vedono. Più di una vuol dire NAT simmetrico: una porta diversa
    /// per ogni destinazione.
    pub fn seen_ports(&self) -> Vec<u16> {
        let mut ports: Vec<u16> = self.votes.lock().unwrap().values().map(|a| a.port()).collect();
        ports.sort_unstable();
        ports.dedup();
        ports
    }

    fn remember(&self, node: Node) {
        let mut known = self.known.lock().unwrap();
        known.retain(|n| n.addr != node.addr);
        known.push(node);
        if known.len() > MAX_KNOWN {
            let extra = known.len() - MAX_KNOWN;
            known.drain(..extra);
        }
    }

    fn forget(&self, addr: SocketAddrV4) {
        self.known.lock().unwrap().retain(|n| n.addr != addr);
    }

    async fn query(&self, to: SocketAddrV4, method: &str, mut args: Dict) -> Option<Dict> {
        let tid = self.next_tid.fetch_add(1, Ordering::Relaxed);
        args.insert(b"id".to_vec(), Value::Bytes(self.id.to_vec()));
        let mut msg = Dict::new();
        msg.insert(b"a".to_vec(), Value::Dict(args));
        msg.insert(b"q".to_vec(), Value::Bytes(method.as_bytes().to_vec()));
        msg.insert(b"ro".to_vec(), Value::Int(1));
        msg.insert(b"t".to_vec(), Value::Bytes(tid.to_be_bytes().to_vec()));
        msg.insert(b"y".to_vec(), Value::Bytes(b"q".to_vec()));
        let mut packet = Vec::new();
        Value::Dict(msg).encode(&mut packet);

        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(tid, tx);
        let reply = match self.socket.send_to(&packet, SocketAddr::V4(to)).await {
            Ok(_) => timeout(QUERY_TIMEOUT, rx).await.ok().and_then(Result::ok),
            Err(_) => None,
        };
        self.pending.lock().unwrap().remove(&tid);
        let Some(reply) = reply else {
            self.forget(to);
            return None;
        };
        if let Some(id) = reply.get(&b"id"[..]).and_then(Value::bytes).and_then(|b| Id::try_from(b).ok()) {
            self.remember(Node { id, addr: to });
        }
        Some(reply)
    }

    /// Entra nella rete se conosce pochi nodi. Ritorna quanti ne conosce dopo.
    pub async fn bootstrap(self: &Arc<Self>) -> usize {
        if self.known() < 16 {
            let me = self.id;
            self.lookup(me, false).await;
        }
        self.known()
    }

    async fn seeds() -> Vec<SocketAddrV4> {
        let mut set = JoinSet::new();
        for host in BOOTSTRAP {
            set.spawn(timeout(Duration::from_secs(4), tokio::net::lookup_host(*host)));
        }
        let mut out = Vec::new();
        while let Some(done) = set.join_next().await {
            if let Ok(Ok(Ok(addrs))) = done {
                out.extend(addrs.filter_map(|a| match a {
                    SocketAddr::V4(a) => Some(a),
                    SocketAddr::V6(_) => None,
                }));
            }
        }
        out
    }

    /// Ricerca iterativa dei nodi più vicini a `target` (get_peers o find_node).
    pub async fn lookup(self: &Arc<Self>, target: Id, peers: bool) -> Lookup {
        // candidati: indirizzo -> id (None per i nodi di ingresso, di cui non sappiamo l'id)
        let mut candidates: HashMap<SocketAddrV4, Option<Id>> =
            self.known.lock().unwrap().iter().map(|n| (n.addr, Some(n.id))).collect();
        if candidates.len() < K {
            for a in Self::seeds().await {
                candidates.entry(a).or_insert(None);
            }
        }
        let far = [0xffu8; 20];
        let dist = |id: &Option<Id>| id.map(|i| distance(&i, &target)).unwrap_or(far);
        let mut queried: HashSet<SocketAddrV4> = HashSet::new();
        let mut responded: Vec<(Node, Vec<u8>)> = Vec::new();
        let mut found: Vec<SocketAddrV4> = Vec::new();
        let mut inflight = JoinSet::new();
        let deadline = Instant::now() + LOOKUP_TIMEOUT;
        let method = if peers { "get_peers" } else { "find_node" };
        let key = if peers { &b"info_hash"[..] } else { &b"target"[..] };

        loop {
            while inflight.len() < ALPHA && queried.len() < MAX_QUERIES {
                let next = candidates
                    .iter()
                    .filter(|(a, _)| !queried.contains(*a))
                    .min_by_key(|(_, id)| dist(id))
                    .map(|(a, id)| (*a, *id));
                let Some((addr, id)) = next else { break };
                // Inutile insistere se abbiamo già K risposte più vicine di questo candidato
                if responded.len() >= K {
                    responded.sort_by_key(|(n, _)| distance(&n.id, &target));
                    if dist(&id) >= distance(&responded[K - 1].0.id, &target) {
                        break;
                    }
                }
                queried.insert(addr);
                let mut args = Dict::new();
                args.insert(key.to_vec(), Value::Bytes(target.to_vec()));
                let me = self.clone();
                inflight.spawn(async move { (addr, me.query(addr, method, args).await) });
            }
            if inflight.is_empty() {
                break;
            }
            let Ok(Some(done)) = tokio::time::timeout_at(deadline, inflight.join_next()).await else { break };
            let Ok((addr, Some(reply))) = done else { continue };
            let Some(id) = reply.get(&b"id"[..]).and_then(Value::bytes).and_then(|b| Id::try_from(b).ok())
            else {
                continue;
            };
            if let Some(nodes) = reply.get(&b"nodes"[..]).and_then(Value::bytes) {
                for c in nodes.as_chunks::<26>().0 {
                    let Some(a) = uncompact(&c[20..]) else { continue };
                    let nid = Id::try_from(&c[..20]).ok();
                    candidates.entry(a).or_insert(nid);
                }
            }
            if let Some(Value::List(values)) = reply.get(&b"values"[..]) {
                for v in values {
                    if let Some(a) = v.bytes().and_then(uncompact) {
                        if !found.contains(&a) {
                            found.push(a);
                        }
                    }
                }
            }
            candidates.insert(addr, Some(id));
            let token = reply.get(&b"token"[..]).and_then(Value::bytes).unwrap_or_default().to_vec();
            responded.push((Node { id, addr }, token));
        }
        if std::env::var_os("ADSK_DHT_DEBUG").is_some() {
            eprintln!(
                "lookup {method}: interrogati {}, risposte {}, peer {}, candidati {}",
                queried.len(),
                responded.len(),
                found.len(),
                candidates.len()
            );
        }
        inflight.abort_all();
        responded.sort_by_key(|(n, _)| distance(&n.id, &target));
        responded.truncate(K);
        Lookup { peers: found, closest: responded }
    }

    /// Chiede di nuovo i peer ai nodi già trovati: un solo giro, molto più rapido di una ricerca.
    pub async fn peers_from(self: &Arc<Self>, target: Id, closest: &[(Node, Vec<u8>)]) -> Vec<SocketAddrV4> {
        let mut set = JoinSet::new();
        for (node, _) in closest {
            let (me, addr) = (self.clone(), node.addr);
            let mut args = Dict::new();
            args.insert(b"info_hash".to_vec(), Value::Bytes(target.to_vec()));
            set.spawn(async move { me.query(addr, "get_peers", args).await });
        }
        let mut found = Vec::new();
        while let Some(done) = set.join_next().await {
            let Ok(Some(reply)) = done else { continue };
            if let Some(Value::List(values)) = reply.get(&b"values"[..]) {
                for a in values.iter().filter_map(|v| v.bytes().and_then(uncompact)) {
                    if !found.contains(&a) {
                        found.push(a);
                    }
                }
            }
        }
        found
    }

    /// Si annuncia sotto `target` presso i nodi trovati. Con `port` = None i nodi usano la porta da
    /// cui arriva la richiesta (quella aperta nel NAT). Ritorna quanti nodi hanno accettato.
    pub async fn announce_to(
        self: &Arc<Self>,
        target: Id,
        closest: &[(Node, Vec<u8>)],
        port: Option<u16>,
    ) -> usize {
        let local = self.socket.local_addr().map(|a| a.port()).unwrap_or(1);
        let mut set = JoinSet::new();
        for (node, token) in closest.iter().filter(|(_, t)| !t.is_empty()) {
            let mut args = Dict::new();
            args.insert(b"implied_port".to_vec(), Value::Int(port.is_none() as i64));
            args.insert(b"info_hash".to_vec(), Value::Bytes(target.to_vec()));
            args.insert(b"port".to_vec(), Value::Int(port.unwrap_or(local) as i64));
            args.insert(b"token".to_vec(), Value::Bytes(token.clone()));
            let (me, addr) = (self.clone(), node.addr);
            set.spawn(async move { me.query(addr, "announce_peer", args).await.is_some() });
        }
        let mut ok = 0;
        while let Some(done) = set.join_next().await {
            ok += done.unwrap_or(false) as usize;
        }
        ok
    }
}

/// Consegna le risposte a chi le aspetta. Le domande degli altri nodi si ignorano (`ro`).
async fn dispatch(dht: Weak<Dht>, mut incoming: mpsc::Receiver<(Vec<u8>, SocketAddr)>) {
    while let Some((data, from)) = incoming.recv().await {
        let Some(dht) = dht.upgrade() else { return };
        let SocketAddr::V4(from) = from else { continue };
        let Some(Value::Dict(msg)) = Value::decode(&data) else { continue };
        let kind = msg.get(&b"y"[..]).and_then(Value::bytes);
        if kind != Some(b"r") && kind != Some(b"e") {
            continue;
        }
        let Some(tid) = msg.get(&b"t"[..]).and_then(Value::bytes).and_then(|t| <[u8; 4]>::try_from(t).ok())
        else {
            continue;
        };
        let Some(waiting) = dht.pending.lock().unwrap().remove(&u32::from_be_bytes(tid)) else { continue };
        // Solo le risposte a una nostra domanda votano il nostro indirizzo pubblico
        if let Some(seen) = msg.get(&b"ip"[..]).and_then(Value::bytes).and_then(uncompact) {
            let mut votes = dht.votes.lock().unwrap();
            if votes.len() >= 64 {
                votes.clear();
            }
            votes.insert(from, seen);
        }
        let body = msg.get(&b"r"[..]).and_then(Value::dict).cloned();
        match body {
            Some(body) if kind == Some(b"r") => {
                let _ = waiting.send(body);
            }
            // errore: chi aspetta riceve None alla chiusura del canale
            _ => drop(waiting),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bencode_andata_e_ritorno() {
        let mut d = Dict::new();
        d.insert(b"t".to_vec(), Value::Bytes(b"aa".to_vec()));
        d.insert(b"y".to_vec(), Value::Bytes(b"q".to_vec()));
        d.insert(b"n".to_vec(), Value::List(vec![Value::Int(-3), Value::Int(42)]));
        let v = Value::Dict(d);
        let mut out = Vec::new();
        v.encode(&mut out);
        assert_eq!(out, b"d1:nli-3ei42ee1:t2:aa1:y1:qe");
        assert_eq!(Value::decode(&out), Some(v));
        assert!(is_krpc(&out));
    }

    #[test]
    fn bencode_rifiuta_dati_rotti() {
        for bad in [&b"d1:y"[..], b"i12", b"5:abc", b"d1:yi1ee_", b"li1e", b"d3:abc"] {
            assert!(Value::decode(bad).is_none(), "{:?}", String::from_utf8_lossy(bad));
        }
        // annidamento eccessivo
        let deep = [vec![b'l'; 100], vec![b'e'; 100]].concat();
        assert!(Value::decode(&deep).is_none());
        // un pacchetto QUIC breve non passa per KRPC
        assert!(!is_krpc(&[0x40, 1, 2, 3, 4, 5]));
        assert!(!is_krpc(b"d1:ai1ee"));
    }

    #[test]
    fn indirizzi_compatti() {
        let a: SocketAddrV4 = "1.2.3.4:6881".parse().unwrap();
        assert_eq!(uncompact(&compact(a)), Some(a));
        assert_eq!(uncompact(&[1, 2, 3, 4, 0, 0]), None);
        assert_eq!(uncompact(&[1, 2, 3]), None);
    }

    /// Prova sulla rete vera: `cargo test -p astrodesk dht -- --ignored`
    #[test]
    #[ignore]
    fn annuncio_e_ricerca_sulla_dht_pubblica() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let open = || async {
                let socket = Arc::new(UdpSocket::bind("0.0.0.0:0").await.unwrap());
                let (tx, rx) = mpsc::channel(256);
                let reader = socket.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 2048];
                    loop {
                        // Windows riporta qui gli ICMP "porta chiusa": non è un errore del socket
                        if let Ok((n, from)) = reader.recv_from(&mut buf).await {
                            let _ = tx.try_send((buf[..n].to_vec(), from));
                        }
                    }
                });
                Dht::new(socket, rx)
            };
            let (a, b) = (open().await, open().await);
            assert!(a.bootstrap().await > 8, "DHT non raggiungibile");
            assert!(b.bootstrap().await > 8);
            let target = key(&[b"astrodesk/test/", &rand::thread_rng().gen::<[u8; 8]>()]);
            let found = a.lookup(target, true).await;
            assert!(found.closest.len() >= 4);
            assert!(a.announce_to(target, &found.closest, Some(4242)).await >= 2);
            let seen = b.lookup(target, true).await;
            println!("esterno: {:?}, peer: {:?}", a.external(), seen.peers);
            assert!(seen.peers.iter().any(|p| p.port() == 4242));
        });
    }
}
