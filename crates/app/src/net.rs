//! Funzioni di rete comuni a chi controlla e a chi è controllato.

use astro_protocol::Hello;
use std::io;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::OnceLock;
use std::time::Duration;

/// Nome scelto dall'app quando il sistema non lo dà in una variabile (Android).
static DEVICE_NAME: OnceLock<String> = OnceLock::new();

pub fn set_device_name(name: String) {
    let _ = DEVICE_NAME.set(name);
}

/// Aggiunge la porta predefinita se manca.
pub fn with_port(addr: &str, port: u16) -> String {
    let addr = addr.trim();
    if addr.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) {
        addr.to_string()
    } else {
        format!("{addr}:{port}")
    }
}

pub fn dial(addr: &str) -> io::Result<TcpStream> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, "indirizzo non trovato");
    for a in addr.to_socket_addrs()? {
        match TcpStream::connect_timeout(&a, Duration::from_secs(8)) {
            Ok(s) => return Ok(s),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Chi sono, per l'altro lato.
pub fn my_hello() -> Hello {
    let name = DEVICE_NAME
        .get()
        .cloned()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok().map(|s| s.trim().to_string()))
        .unwrap_or_default();
    let os = if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "android") {
        "android"
    } else {
        "linux"
    };
    Hello {
        name,
        os: os.into(),
        version: env!("CARGO_PKG_VERSION").into(),
        codecs: caps(),
        audio: crate::audio::available(),
    }
}

/// Codec e capacità annunciati nell'Hello. Accesso sempre attivo e ricerca dei file solo nella
/// versione per computer: l'app Android non conserva chiavi e non fa da host.
fn caps() -> Vec<String> {
    let mut caps = vec!["h264".into(), "jpeg".into(), astro_protocol::GAME_CAPS.into()];
    if cfg!(feature = "desktop") {
        caps.extend([astro_protocol::TRUST_CAPS.into(), astro_protocol::SEARCH_CAPS.into()]);
    }
    caps
}
