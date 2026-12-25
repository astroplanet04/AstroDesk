//! Relay vero in memoria su 127.0.0.1, più i casi limite del rendezvous.

use super::*;

const SHORT: Duration = Duration::from_millis(300);

fn relay() -> SocketAddr {
    // La porta scelta dal sistema per il TCP deve essere libera anche in UDP
    let listener = loop {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        if UdpSocket::bind(l.local_addr().unwrap()).is_ok() {
            break l;
        }
    };
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || serve(listener, None));
    addr
}

fn dial(addr: SocketAddr, line: &str) -> TcpStream {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write_line(&mut s, line).unwrap();
    s
}

/// Sessione completa via TCP: ritorna viewer, host e il sid visto da entrambi.
fn session(addr: SocketAddr) -> (TcpStream, TcpStream, String) {
    let mut control = dial(addr, "HOST 123456789 segreto");
    assert_eq!(read_line(&mut control).unwrap(), "OK");
    let mut viewer = dial(addr, "CONNECT 123456789");
    let sid = read_line(&mut control).unwrap().strip_prefix("SESSION ").unwrap().to_string();
    let host = dial(addr, &format!("ACCEPT {sid}"));
    assert_eq!(read_line(&mut viewer).unwrap(), format!("OK {sid}"));
    (viewer, host, sid)
}

fn udp() -> UdpSocket {
    let s = UdpSocket::bind("127.0.0.1:0").unwrap();
    s.set_read_timeout(Some(SHORT)).unwrap();
    s
}

fn answer(s: &UdpSocket) -> Option<String> {
    let mut buf = [0; 200];
    let (n, _) = s.recv_from(&mut buf).ok()?;
    Some(String::from_utf8(buf[..n].to_vec()).unwrap())
}

fn peer(s: &UdpSocket) -> Option<String> {
    Some(format!("PEER {}", s.local_addr().unwrap()))
}

fn empty() -> Relay {
    Relay {
        state: Mutex::default(),
        meetings: Mutex::default(),
        file: None,
        connections: AtomicUsize::new(0),
        per_ip: Mutex::default(),
    }
}

fn at(port: u16) -> SocketAddr {
    SocketAddr::from(([203, 0, 113, 1], port))
}

#[test]
fn sid_a_entrambi_e_dati_inoltrati() {
    let (mut viewer, mut host, _) = session(relay());
    write_line(&mut viewer, "dal viewer").unwrap();
    assert_eq!(read_line(&mut host).unwrap(), "dal viewer");
    write_line(&mut host, "dall'host").unwrap();
    assert_eq!(read_line(&mut viewer).unwrap(), "dall'host");
}

#[test]
fn errori_tcp() {
    let addr = relay();
    assert!(read_line(&mut dial(addr, "CONNECT 999999999")).unwrap().starts_with("ERR "));
    assert!(read_line(&mut dial(addr, "HOST 12 x")).unwrap().starts_with("ERR id"));
    let mut first = dial(addr, "HOST 123456789 segreto");
    assert_eq!(read_line(&mut first).unwrap(), "OK");
    assert_eq!(read_line(&mut dial(addr, "HOST 123456789 altro")).unwrap(), "ERR occupato");
}

#[test]
fn rendezvous_completo() {
    let addr = relay();
    let (_viewer, _host, sid) = session(addr);
    let (h, v) = (udp(), udp());
    h.send_to(format!("PUNCH {sid} h").as_bytes(), addr).unwrap();
    assert_eq!(answer(&h), None, "l'altro lato non c'è ancora");
    v.send_to(format!("PUNCH {sid} v").as_bytes(), addr).unwrap();
    assert_eq!(answer(&v), peer(&h));
    assert_eq!(answer(&h), peer(&v));
    // Risposta persa: chi ripete la riceve di nuovo, l'altro non viene disturbato
    h.send_to(format!("PUNCH {sid} h").as_bytes(), addr).unwrap();
    assert_eq!(answer(&h), peer(&v));
    assert_eq!(answer(&v), None);
}

#[test]
fn datagrammi_estranei_ignorati() {
    let addr = relay();
    let (_viewer, _host, sid) = session(addr);
    let (h, v) = (udp(), udp());
    let good = format!("PUNCH {sid} h");
    for bad in [
        String::new(),
        "PUNCH".into(),
        format!("PUNCH {sid} x"),
        format!("PUNCH {} h", "0".repeat(32)),
        format!("{good} {}", "a".repeat(40)),
        // macOS limita i datagrammi UDP in uscita a 9216 byte di default.
        "x".repeat(if cfg!(target_os = "macos") { 8192 } else { 20_000 }),
    ] {
        h.send_to(bad.as_bytes(), addr).unwrap();
    }
    h.send_to(&[0xFF; 40], addr).unwrap();
    v.send_to(format!("PUNCH {sid} v").as_bytes(), addr).unwrap();
    assert_eq!(answer(&v), None, "nessuno di quei datagrammi registra l'host");
    // Un socket chiuso subito dopo l'invio (ICMP su Windows) non deve fermare il relay
    drop(v);
    h.send_to(good.as_bytes(), addr).unwrap();
    assert!(answer(&h).unwrap().starts_with("PEER 127.0.0.1:"));
    h.send_to(good.as_bytes(), addr).unwrap();
    assert!(answer(&h).is_some());
}

#[test]
fn incontro_chiuso_con_la_sessione() {
    let addr = relay();
    let (viewer, host, sid) = session(addr);
    drop((viewer, host));
    thread::sleep(SHORT);
    let (h, v) = (udp(), udp());
    h.send_to(format!("PUNCH {sid} h").as_bytes(), addr).unwrap();
    v.send_to(format!("PUNCH {sid} v").as_bytes(), addr).unwrap();
    assert_eq!(answer(&v), None);
}

#[test]
fn scadenza_e_limite() {
    let r = empty();
    let now = Instant::now();
    r.open_meeting("a", now);
    assert!(r.punch(b"PUNCH a h", at(1), now).is_empty());
    assert_eq!(r.punch(b"PUNCH a v", at(2), now), [(at(2), at(1)), (at(1), at(2))]);
    let late = now + MEETING_TTL;
    assert!(r.punch(b"PUNCH a h", at(1), late).is_empty());
    for i in 0..MAX_MEETINGS + 10 {
        r.open_meeting(&format!("s{i}"), late);
    }
    let meetings = r.meetings.lock().unwrap();
    assert_eq!(meetings.len(), MAX_MEETINGS);
    assert!(!meetings.contains_key("a"), "la voce scaduta lascia il posto");
}

#[test]
fn indirizzo_cambiato_e_ipv4_mappati() {
    let r = empty();
    let now = Instant::now();
    r.open_meeting("a", now);
    let mapped: SocketAddr = "[::ffff:198.51.100.7]:5000".parse().unwrap();
    r.punch(b"PUNCH a h", mapped, now);
    let plain: SocketAddr = "198.51.100.7:5000".parse().unwrap();
    // Si risponde all'indirizzo visto dal socket, ma all'altro lato va quello IPv4
    assert_eq!(r.punch(b"PUNCH a v", at(2), now), [(at(2), plain), (mapped, at(2))]);
    // Il NAT ha cambiato porta: l'host riceve il nuovo indirizzo
    assert_eq!(r.punch(b"PUNCH a v", at(3), now), [(at(3), plain), (mapped, at(3))]);
}
