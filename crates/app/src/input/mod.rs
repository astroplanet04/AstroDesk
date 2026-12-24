//! Mouse e tastiera: iniezione sul PC controllato, cattura su chi controlla.
//! In rete i tasti viaggiano come codici di scansione PC (set 1), uguali per tutti i sistemi.

use std::sync::atomic::AtomicBool;

pub mod keys;
#[cfg(not(windows))]
mod other;
#[cfg(windows)]
mod windows;
#[cfg(not(windows))]
pub use other::*;
#[cfg(windows)]
pub use windows::*;

/// Attivo solo quando la finestra della sessione ha il focus.
pub static CAPTURE: AtomicBool = AtomicBool::new(false);

/// True dove la tastiera si legge dagli eventi della finestra invece che da un hook di sistema.
pub const KEYS_FROM_WINDOW: bool = !cfg!(windows);
