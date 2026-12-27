//! Con la feature `desktop` (predefinita) c'è tutto il programma; senza resta il lato di chi
//! controlla, usato dall'app Android.

#[cfg(all(windows, feature = "desktop"))]
pub mod agent;
pub mod audio;
#[cfg(feature = "desktop")]
pub mod capture;
#[cfg(feature = "desktop")]
pub mod clipboard;
pub mod config;
pub mod dht;
#[cfg(feature = "desktop")]
pub mod flow;
#[cfg(feature = "desktop")]
pub mod host;
#[cfg(feature = "desktop")]
pub mod input;
pub mod net;
pub mod p2p;
#[cfg(all(windows, feature = "desktop"))]
pub mod service;
#[cfg(feature = "desktop")]
pub mod system;
pub mod transfer;
#[cfg(feature = "desktop")]
pub mod ui;
#[cfg(feature = "desktop")]
pub mod update;
#[cfg(feature = "desktop")]
pub mod upnp;
pub mod video;
pub mod viewer;
pub mod wan;

/// Argomento dell'avvio con il sistema: AstroDesk parte nascosto nell'area di notifica.
pub const BACKGROUND_ARG: &str = "--background";

/// Senza `desktop` restano solo le tabelle dei tasti.
#[cfg(not(feature = "desktop"))]
pub mod input {
    pub mod keys;
}

/// Senza `desktop` restano solo testi, colori e componenti comuni.
#[cfg(not(feature = "desktop"))]
pub mod ui {
    pub mod i18n;
    pub mod theme;
}
