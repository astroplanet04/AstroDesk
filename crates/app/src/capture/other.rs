//! Cattura dello schermo su Linux (X11, Wayland via portale) e macOS, con xcap.

use super::{Area, Shot};
use enigo::{Enigo, Mouse, Settings};

/// Su Windows serve per gli schermi scalati; qui non c'è niente da fare.
pub fn dpi_aware() {}

/// Monitor collegati; il principale è il primo.
pub fn monitors() -> Vec<Area> {
    let Ok(list) = xcap::Monitor::all() else { return Vec::new() };
    let mut out: Vec<(bool, Area)> = list
        .iter()
        .filter_map(|m| {
            let area = Area {
                x: m.x().ok()?,
                y: m.y().ok()?,
                w: m.width().ok()? as i32,
                h: m.height().ok()? as i32,
            };
            Some((!m.is_primary().unwrap_or(false), area))
        })
        .collect();
    out.sort_by_key(|(secondary, a)| (*secondary, a.x, a.y));
    out.into_iter().map(|(_, a)| a).collect()
}

pub struct Grabber {
    monitor: xcap::Monitor,
    buffer: Vec<u8>,
    mouse: Option<Enigo>,
    pub area: Area,
}

impl Grabber {
    pub fn new(area: Area) -> Option<Self> {
        let monitor = xcap::Monitor::all().ok()?.into_iter().find(|m| {
            (m.x().ok(), m.y().ok(), m.width().ok(), m.height().ok())
                == (Some(area.x), Some(area.y), Some(area.w as u32), Some(area.h as u32))
        })?;
        let mouse = Enigo::new(&Settings::default()).ok();
        Some(Self { monitor, buffer: Vec::new(), mouse, area })
    }

    /// Pixel BGRA; None se lo schermo non è accessibile (permesso negato su macOS).
    pub fn grab(&mut self) -> Option<Shot<'_>> {
        let image = self.monitor.capture_image().ok()?;
        let (width, height) = (image.width() as usize, image.height() as usize);
        self.buffer = image.into_raw();
        // xcap dà RGBA, il resto del programma lavora in BGRA
        for px in self.buffer.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        // La cattura non include il puntatore: lo disegniamo noi
        if let Some((x, y)) = self.mouse.as_ref().and_then(|m| m.location().ok()) {
            let scale = width as f32 / self.area.w.max(1) as f32;
            let px = ((x - self.area.x) as f32 * scale) as i32;
            let py = ((y - self.area.y) as f32 * scale) as i32;
            draw_cursor(&mut self.buffer, width, height, px, py, scale.max(1.0));
        }
        Some(Shot { width, height, data: &self.buffer })
    }
}

/// Freccia: 1 = bordo nero, 2 = interno bianco.
const ARROW: [&str; 17] = [
    "1",
    "11",
    "121",
    "1221",
    "12221",
    "122221",
    "1222221",
    "12222221",
    "122222221",
    "1222222221",
    "12222211111",
    "1221221",
    "121 1221",
    "11  1221",
    "1    1221",
    "     1221",
    "      11",
];

fn draw_cursor(buf: &mut [u8], w: usize, h: usize, x: i32, y: i32, scale: f32) {
    let s = scale.round() as i32;
    for (row, line) in ARROW.iter().enumerate() {
        for (col, c) in line.bytes().enumerate() {
            let color = match c {
                b'1' => 0u8,
                b'2' => 255,
                _ => continue,
            };
            for dy in 0..s {
                for dx in 0..s {
                    let (px, py) = (x + col as i32 * s + dx, y + row as i32 * s + dy);
                    if px >= 0 && py >= 0 && (px as usize) < w && (py as usize) < h {
                        let i = (py as usize * w + px as usize) * 4;
                        buf[i..i + 3].fill(color);
                    }
                }
            }
        }
    }
}
