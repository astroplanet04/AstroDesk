//! Con la feature `desktop` (predefinita) c'è tutto il programma; senza resta il lato di chi
//! controlla, usato dall'app Android.

#[cfg(all(windows, feature = "desktop"))]
pub mod agent;
pub mod audio;
#[cfg(feature = "desktop")]
pub mod capture;
pub mod config;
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
pub mod video;
pub mod viewer;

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
