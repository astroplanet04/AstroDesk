//! Linux e macOS: iniezione con enigo. La tastiera di chi controlla arriva dalla finestra.

use super::keys;
use crate::capture::Area;
use enigo::{Axis, Button, Coordinate, Direction, Enigo, Keyboard, Mouse, Settings};
use std::collections::HashSet;
use std::sync::mpsc::Sender;

/// Ricorda cosa è premuto, così a fine sessione non restano tasti incastrati.
pub struct Injector {
    enigo: Option<Enigo>,
    keys: HashSet<(u16, bool)>,
    buttons: HashSet<u8>,
    /// resto della rotella sotto lo scatto intero (120)
    wheel: (i32, i32),
}

impl Default for Injector {
    fn default() -> Self {
        // Su macOS chiede il permesso "Accessibilità" la prima volta
        let settings = Settings { open_prompt_to_get_permissions: true, ..Settings::default() };
        Self {
            enigo: Enigo::new(&settings).ok(),
            keys: HashSet::new(),
            buttons: HashSet::new(),
            wheel: (0, 0),
        }
    }
}

impl Injector {
    /// x,y vanno da 0 a 65535 sul monitor `area`.
    pub fn move_to(&mut self, area: Area, x: u16, y: u16) {
        let px = area.x + (x as i64 * (area.w as i64 - 1) / 65535) as i32;
        let py = area.y + (y as i64 * (area.h as i64 - 1) / 65535) as i32;
        if let Some(e) = self.enigo.as_mut() {
            let _ = e.move_mouse(px, py, Coordinate::Abs);
        }
    }

    /// Spostamento relativo, per i giochi con il puntatore catturato.
    pub fn move_by(&mut self, dx: i32, dy: i32) {
        if let Some(e) = self.enigo.as_mut().filter(|_| dx != 0 || dy != 0) {
            let _ = e.move_mouse(dx, dy, Coordinate::Rel);
        }
    }

    pub fn button(&mut self, button: u8, down: bool) {
        let b = match button {
            0 => Button::Left,
            1 => Button::Right,
            2 => Button::Middle,
            _ => return,
        };
        if down {
            self.buttons.insert(button);
        } else {
            self.buttons.remove(&button);
        }
        if let Some(e) = self.enigo.as_mut() {
            let _ = e.button(b, if down { Direction::Press } else { Direction::Release });
        }
    }

    /// dx, dy come su Windows: 120 = uno scatto, positivo = su / destra.
    pub fn wheel(&mut self, dx: i32, dy: i32) {
        self.wheel.0 += dx.clamp(-1200, 1200);
        self.wheel.1 += dy.clamp(-1200, 1200);
        let (sx, sy) = (self.wheel.0 / 120, self.wheel.1 / 120);
        self.wheel = (self.wheel.0 % 120, self.wheel.1 % 120);
        let Some(e) = self.enigo.as_mut() else { return };
        // Per enigo positivo = giù
        if sy != 0 {
            let _ = e.scroll(-sy, Axis::Vertical);
        }
        if sx != 0 {
            let _ = e.scroll(sx, Axis::Horizontal);
        }
    }

    pub fn key(&mut self, scan: u16, extended: bool, down: bool) {
        let code = if cfg!(target_os = "macos") {
            keys::to_mac(scan, extended)
        } else {
            keys::to_x11(scan, extended)
        };
        let Some(code) = code else { return };
        if down {
            self.keys.insert((scan, extended));
        } else {
            self.keys.remove(&(scan, extended));
        }
        if let Some(e) = self.enigo.as_mut() {
            let _ = e.raw(code, if down { Direction::Press } else { Direction::Release });
        }
    }

    pub fn release_all(&mut self) {
        for (scan, ext) in std::mem::take(&mut self.keys) {
            self.key(scan, ext, false);
        }
        for b in self.buttons.clone() {
            self.button(b, false);
        }
    }
}

impl Drop for Injector {
    fn drop(&mut self) {
        self.release_all();
    }
}

/// Qui non c'è un hook di sistema: i tasti li legge la finestra della sessione.
pub fn keyboard_sink(_tx: Sender<(u16, bool, bool)>) {}
