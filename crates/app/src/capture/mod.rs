//! Cattura dello schermo e codifica delle sole zone cambiate.

use astro_protocol::Tile;
use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use rayon::prelude::*;

#[cfg(windows)]
mod dxgi;
#[cfg(not(windows))]
mod other;
#[cfg(windows)]
mod windows;
#[cfg(not(windows))]
pub use other::*;
#[cfg(windows)]
pub use windows::*;

/// Chi controlla sta usando il mouse normale (non quello da gioco). Se intanto Windows nasconde il
/// puntatore (PC senza mouse collegato, schermo touch) la cattura disegna la freccia standard:
/// senza, chi controlla non saprebbe dove si trova. In modalità gioco resta nascosto, come vuole il gioco.
pub static POINTER_FALLBACK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Rettangolo di un monitor in coordinate del desktop (quelle usate dal mouse).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Un fotogramma BGRA. Su macOS Retina ha più pixel dell'Area.
pub struct Shot<'a> {
    pub width: usize,
    pub height: usize,
    pub data: &'a [u8],
}

const BLOCK: usize = 64;
const MAX_RUN: usize = 8;

/// Rettangoli (x, y, w, h) cambiati rispetto a `prev`, unendo i blocchi vicini.
pub fn changed(prev: &[u8], now: &[u8], w: usize, h: usize) -> Vec<(usize, usize, usize, usize)> {
    let full = prev.len() != now.len();
    let mut out = Vec::new();
    for y in (0..h).step_by(BLOCK) {
        let bh = BLOCK.min(h - y);
        let mut run: Option<usize> = None;
        let mut x = 0;
        while x < w {
            let bw = BLOCK.min(w - x);
            let differs = full
                || (y..y + bh).any(|row| {
                    let s = (row * w + x) * 4;
                    prev[s..s + bw * 4] != now[s..s + bw * 4]
                });
            if differs {
                let start = *run.get_or_insert(x);
                if x + bw - start >= BLOCK * MAX_RUN {
                    out.push((start, y, x + bw - start, bh));
                    run = None;
                }
            } else if let Some(start) = run.take() {
                out.push((start, y, x - start, bh));
            }
            x += bw;
        }
        if let Some(start) = run {
            out.push((start, y, w - start, bh));
        }
    }
    out
}

/// Comprime in parallelo i rettangoli cambiati.
pub fn encode(now: &[u8], width: usize, rects: &[(usize, usize, usize, usize)], quality: u8) -> Vec<Tile> {
    rects
        .par_iter()
        .filter_map(|&(x, y, w, h)| {
            let mut raw = Vec::with_capacity(w * h * 4);
            for row in y..y + h {
                let s = (row * width + x) * 4;
                raw.extend_from_slice(&now[s..s + w * 4]);
            }
            let mut jpeg = Vec::new();
            let mut enc = Encoder::new(&mut jpeg, quality);
            // In alta qualità niente sottocampionamento: il testo colorato resta nitido
            enc.set_sampling_factor(if quality >= 80 {
                SamplingFactor::F_1_1
            } else {
                SamplingFactor::F_2_2
            });
            enc.encode(&raw, w as u16, h as u16, ColorType::Bgra).ok()?;
            Some(Tile { x: x as u32, y: y as u32, w: w as u32, h: h as u32, jpeg })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rileva_solo_le_zone_cambiate() {
        let (w, h) = (1000, 300);
        let a = vec![0u8; w * h * 4];
        assert!(changed(&a, &a, w, h).is_empty());
        let mut b = a.clone();
        b[(299 * w + 999) * 4] = 1; // ultimo pixel
        assert_eq!(changed(&a, &b, w, h), vec![(960, 256, 40, 44)]);
        // il primo fotogramma copre tutto lo schermo
        let area: usize = changed(&[], &a, w, h).iter().map(|r| r.2 * r.3).sum();
        assert_eq!(area, w * h);
    }
}
