//! Cattura dello schermo con GDI e codifica delle sole zone cambiate.

use astro_protocol::Tile;
use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use rayon::prelude::*;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Senza questo Windows restituisce coordinate scalate sugli schermi al 125%/150%.
pub fn dpi_aware() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

unsafe extern "system" fn add_monitor(_: HMONITOR, _: HDC, r: *mut RECT, data: LPARAM) -> i32 {
    let list = &mut *(data as *mut Vec<Area>);
    let r = *r;
    list.push(Area { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top });
    1
}

/// Monitor collegati; il principale (in 0,0) è il primo.
pub fn monitors() -> Vec<Area> {
    let mut list: Vec<Area> = Vec::new();
    unsafe {
        EnumDisplayMonitors(null_mut(), null(), Some(add_monitor), &mut list as *mut _ as LPARAM);
    }
    list.sort_by_key(|a| (a.x != 0 || a.y != 0, a.x, a.y));
    list
}

pub struct Grabber {
    screen: HDC,
    mem: HDC,
    bitmap: HBITMAP,
    bits: *mut u8,
    pub area: Area,
}

impl Grabber {
    pub fn new(area: Area) -> Option<Self> {
        unsafe {
            let screen = GetDC(null_mut());
            let mem = CreateCompatibleDC(screen);
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = area.w;
            info.bmiHeader.biHeight = -area.h; // negativo = righe dall'alto
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(mem, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bitmap.is_null() {
                DeleteDC(mem);
                ReleaseDC(null_mut(), screen);
                return None;
            }
            SelectObject(mem, bitmap);
            Some(Self { screen, mem, bitmap, bits: bits.cast(), area })
        }
    }

    /// Ritorna i pixel BGRA; None se lo schermo non è accessibile (UAC, blocco).
    pub fn grab(&mut self) -> Option<&[u8]> {
        let a = self.area;
        unsafe {
            if BitBlt(self.mem, 0, 0, a.w, a.h, self.screen, a.x, a.y, SRCCOPY | CAPTUREBLT) == 0 {
                return None;
            }
            self.draw_cursor();
            GdiFlush();
            Some(std::slice::from_raw_parts(self.bits, (a.w * a.h * 4) as usize))
        }
    }

    unsafe fn draw_cursor(&self) {
        let mut ci: CURSORINFO = std::mem::zeroed();
        ci.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut ci) == 0 || ci.flags & CURSOR_SHOWING == 0 {
            return;
        }
        let mut icon: ICONINFO = std::mem::zeroed();
        if GetIconInfo(ci.hCursor, &mut icon) == 0 {
            return;
        }
        let x = ci.ptScreenPos.x - self.area.x - icon.xHotspot as i32;
        let y = ci.ptScreenPos.y - self.area.y - icon.yHotspot as i32;
        DrawIconEx(self.mem, x, y, ci.hCursor, 0, 0, 0, null_mut(), DI_NORMAL);
        // GetIconInfo crea due bitmap da liberare
        DeleteObject(icon.hbmMask);
        DeleteObject(icon.hbmColor);
    }
}

impl Drop for Grabber {
    fn drop(&mut self) {
        unsafe {
            DeleteDC(self.mem);
            DeleteObject(self.bitmap);
            ReleaseDC(null_mut(), self.screen);
        }
    }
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
