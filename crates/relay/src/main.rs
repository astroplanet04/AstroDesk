use std::net::TcpListener;

fn main() {
    // Uso: astro-relay [indirizzo:porta] [file-degli-id]
    let mut args = std::env::args().skip(1);
    let addr = args.next().unwrap_or_else(|| format!("0.0.0.0:{}", astro_protocol::RELAY_PORT));
    let file = args.next().unwrap_or_else(|| "relay-ids.txt".into());
    let listener = TcpListener::bind(&addr).unwrap_or_else(|e| {
        eprintln!("Impossibile ascoltare su {addr}: {e}");
        std::process::exit(1);
    });
    println!("AstroDesk relay in ascolto su {addr}");
    astro_relay::serve(listener, Some(file.into()));
}
