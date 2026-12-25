//! Prova della connessione con l'ID senza relay tra due reti vere.
//!
//! Sul PC da controllare:   cargo run --example wan_probe -- host <id>
//! Sull'altro PC:           cargo run --example wan_probe -- viewer <id>
//!
//! Entrambi usano la password "probe-pass". Il viewer manda un messaggio di chat, l'host risponde,
//! il viewer stampa il tempo di andata e ritorno ed esce con 0 se tutto è andato bene.
//! Con ADSK_DHT_DEBUG=1 si vedono i passi della ricerca sulla DHT.

use astro_protocol::{handshake_host, handshake_viewer, Msg};
use astrodesk::wan;
use std::sync::Arc;
use std::time::{Duration, Instant};

const PASSWORD: &str = "probe-pass";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["host", id] => host(id),
        ["viewer", id] => std::process::exit(viewer(id)),
        _ => {
            eprintln!("uso: wan_probe host <id> | wan_probe viewer <id>");
            std::process::exit(2);
        }
    }
}

fn host(id: &str) {
    let on_stream: wan::OnStream = Arc::new(|stream| {
        let from = stream.peer_addr();
        println!("connessione QUIC da {from}");
        match handshake_host(stream, &[PASSWORD.into()]) {
            Ok((mut w, mut r, _)) => {
                while let Ok(msg) = r.recv() {
                    if let Msg::Chat(text) = msg {
                        println!("chat da {from}: {text}");
                        let _ = w.send(&Msg::Chat(format!("risposta a: {text}")));
                    }
                }
                println!("sessione con {from} chiusa");
            }
            Err(e) => println!("handshake fallito con {from}: {e}"),
        }
    });
    let beacon = wan::Beacon::start(id, astro_protocol::DIRECT_PORT, true, on_stream).expect("beacon");
    println!("host {id} sulla porta UDP {}", beacon.port);
    let mut last = wan::BeaconStatus::default();
    loop {
        let now = beacon.status();
        if now != last {
            println!("stato: {} (online: {})", now.text, now.online);
            if !now.invite.is_empty() && now.invite != last.invite {
                println!("invito: {}", now.invite);
            }
            last = now;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn viewer(id: &str) -> i32 {
    let started = Instant::now();
    let stream = match wan::dial_id(id, Duration::from_secs(60)) {
        Ok(s) => s,
        Err(e) => {
            println!("FALLITO dopo {:?}: {e}", started.elapsed());
            return 1;
        }
    };
    println!("via diretta aperta in {:?} verso {}", started.elapsed(), stream.peer_addr());
    let (mut w, mut r) = match handshake_viewer(stream, PASSWORD) {
        Ok(c) => c,
        Err(e) => {
            println!("FALLITO nell'handshake: {e}");
            return 1;
        }
    };
    for i in 0..5 {
        let sent = Instant::now();
        if w.send(&Msg::Chat(format!("ciao {i}"))).is_err() {
            println!("FALLITO: invio");
            return 1;
        }
        loop {
            match r.recv() {
                Ok(Msg::Chat(text)) => {
                    println!("{text} in {:?}", sent.elapsed());
                    break;
                }
                Ok(_) => {}
                Err(e) => {
                    println!("FALLITO: ricezione {e}");
                    return 1;
                }
            }
        }
    }
    println!("OK: sessione cifrata via P2P senza relay");
    0
}
