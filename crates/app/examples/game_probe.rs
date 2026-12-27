//! Misura della sessione su una linea lenta simulata: host e viewer veri, schermo vero.
//!
//! `cargo run --release --example game_probe -- <kbit/s> <ms per direzione> <secondi> [qualità]`
//!
//! In mezzo c'è una coda senza limite davanti alla capacità scelta, come un modem DSL o un router
//! FWA: se l'host manda troppo, il ritardo cresce. Ogni secondo stampa fotogrammi ricevuti, banda,
//! risoluzione e latenza (ping che viaggia sulla stessa connessione del video, quindi dietro ai
//! fotogrammi in coda). Con `ADSK_FLOW_DEBUG=1` l'host stampa anche le sue decisioni.
use astro_protocol::Msg;
use astrodesk::config::Config;
use astrodesk::host::Host;
use astrodesk::viewer::{Event, Session};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

fn pipe(mut from: TcpStream, mut to: TcpStream, kbps: f64, delay: Duration) {
    let (tx, rx) = mpsc::channel::<(Instant, Vec<u8>)>();
    thread::spawn(move || {
        let mut free = Instant::now();
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let n = match from.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            // Quando l'ultimo byte esce dalla coda, più il ritardo della linea
            free = free.max(Instant::now()) + Duration::from_secs_f64(n as f64 * 8.0 / (kbps * 1000.0));
            if tx.send((free + delay, buf[..n].to_vec())).is_err() {
                break;
            }
        }
    });
    for (at, data) in rx {
        thread::sleep(at.saturating_duration_since(Instant::now()));
        if to.write_all(&data).is_err() {
            break;
        }
    }
    let _ = to.shutdown(std::net::Shutdown::Both);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 {
        eprintln!("uso: game_probe <kbit/s> <ms per direzione> <secondi> [qualità 40|65|88]");
        std::process::exit(2);
    }
    let kbps: f64 = args[1].parse().expect("kbit/s");
    let delay = Duration::from_millis(args[2].parse().expect("ms"));
    let secs: u64 = args[3].parse().expect("secondi");
    let quality: u8 = args.get(4).and_then(|q| q.parse().ok()).unwrap_or(65);
    astrodesk::capture::dpi_aware();

    let dir = std::env::temp_dir().join(format!("astrodesk-probe-{}", std::process::id()));
    let config = Config {
        relay: String::new(),
        fixed_password: "probe-password".into(),
        ask_approval: false,
        p2p: false,
        ..Config::default()
    };
    let host = Host::new(config, dir.clone(), Box::new(|| {}));
    let direct = TcpListener::bind("127.0.0.1:0").unwrap();
    let host_addr = direct.local_addr().unwrap();
    let h = host.clone();
    thread::spawn(move || h.serve_direct(direct));

    let link = TcpListener::bind("127.0.0.1:0").unwrap();
    let link_addr = link.local_addr().unwrap().to_string();
    thread::spawn(move || {
        for client in link.incoming().flatten() {
            let Ok(server) = TcpStream::connect(host_addr) else { continue };
            let _ = client.set_nodelay(true);
            let _ = server.set_nodelay(true);
            let (c2, s2) = (client.try_clone().unwrap(), server.try_clone().unwrap());
            thread::spawn(move || pipe(client, server, kbps, delay));
            thread::spawn(move || pipe(s2, c2, kbps, delay));
        }
    });

    println!("linea: {kbps} kbit/s, {} ms per direzione, qualità {quality}", delay.as_millis());
    let s = Session::connect(&link_addr, "probe-password", "", dir.join("ricevuti"), || {}).unwrap();
    s.send(Msg::Quality(quality));
    let start = Instant::now();
    let (mut frames, mut size, mut window) = (0u32, (0, 0), Instant::now());
    let mut rows = Vec::new();
    while start.elapsed() < Duration::from_secs(secs) {
        thread::sleep(Duration::from_millis(5));
        for e in s.events.lock().unwrap().drain(..) {
            match e {
                Event::Frame(f) => {
                    frames += 1;
                    size = (f.width, f.height);
                }
                Event::Closed(r) => panic!("sessione chiusa: {r}"),
                _ => {}
            }
        }
        if window.elapsed() >= Duration::from_secs(1) {
            let st = *s.stats.lock().unwrap();
            let fps = frames as f64 / window.elapsed().as_secs_f64();
            println!(
                "{:>3} s: {:>3.0} fps ricevuti, {:>5.2} Mbit/s, {}x{}, ping {} ms",
                start.elapsed().as_secs(),
                fps,
                st.kbit as f64 / 1000.0,
                size.0,
                size.1,
                st.ping_ms
            );
            rows.push((fps, st.kbit, st.ping_ms));
            (frames, window) = (0, Instant::now());
        }
    }
    // Riassunto della seconda metà, a regime
    let tail = &rows[rows.len() / 2..];
    let n = tail.len().max(1) as f64;
    let fps = tail.iter().map(|r| r.0).sum::<f64>() / n;
    let mbit = tail.iter().map(|r| r.1 as f64).sum::<f64>() / n / 1000.0;
    let ping = tail.iter().map(|r| r.2 as f64).sum::<f64>() / n;
    let worst = tail.iter().map(|r| r.2).max().unwrap_or(0);
    println!(
        "a regime: {fps:.0} fps, {mbit:.2} Mbit/s, ping medio {ping:.0} ms (peggiore {worst} ms, linea {} ms)",
        delay.as_millis() * 2
    );
    drop(s);
    let _ = std::fs::remove_dir_all(dir);
}
