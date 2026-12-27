//! Cattura dello schermo su Windows: Desktop Duplication, oppure GDI dove non è disponibile.

use super::dxgi::DxgiGrabber;
use super::{Area, Shot};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};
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

const RETRY_MIN: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(60);

pub struct Grabber {
    pub area: Area,
    gdi: GdiGrabber,
    dxgi: Option<DxgiGrabber>,
    retry_at: Instant,
    retry_delay: Duration,
}

impl Grabber {
    pub fn new(area: Area) -> Option<Self> {
        // DXGI si apre al primo grab: chi sostituisce un Grabber ha ancora aperto quello vecchio,
        // e Windows rifiuta due duplicazioni dello stesso schermo
        let gdi = GdiGrabber::new(area)?;
        Some(Self { area, gdi, dxgi: None, retry_at: Instant::now(), retry_delay: RETRY_MIN })
    }

    /// Pixel BGRA; None se lo schermo non è accessibile (UAC, blocco).
    pub fn grab(&mut self) -> Option<Shot<'_>> {
        if self.dxgi.is_none() && Instant::now() >= self.retry_at {
            self.dxgi = DxgiGrabber::new(self.area);
            // Dove DXGI non esiste i tentativi diventano sempre più rari
            self.retry_delay =
                if self.dxgi.is_some() { RETRY_MIN } else { (self.retry_delay * 2).min(RETRY_MAX) };
            self.retry_at = Instant::now() + self.retry_delay;
        }
        if self.dxgi.as_mut().is_some_and(|d| d.grab().is_some()) {
            return self.dxgi.as_ref().map(|d| d.shot());
        }
        if self.dxgi.take().is_some() {
            self.retry_at = Instant::now() + self.retry_delay;
        }
        self.gdi.grab()
    }

    #[cfg(test)]
    pub(super) fn uses_dxgi(&self) -> bool {
        self.dxgi.is_some()
    }
}

/// Bitmap in memoria su cui GDI può disegnare: pixel BGRA, righe dall'alto.
pub(super) struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u8,
    pub w: usize,
    pub h: usize,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Option<Self> {
        if w <= 0 || h <= 0 {
            return None;
        }
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = w;
            info.bmiHeader.biHeight = -h; // negativo = righe dall'alto
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bitmap.is_null() {
                DeleteDC(dc);
                return None;
            }
            SelectObject(dc, bitmap);
            Some(Self { dc, bitmap, bits: bits.cast(), w: w as usize, h: h as usize })
        }
    }

    pub fn pixels(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, self.w * self.h * 4) }
    }

    pub fn pixels_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.w * self.h * 4) }
    }

    pub fn draw(&mut self, c: &Cursor) {
        unsafe {
            DrawIconEx(self.dc, c.x, c.y, c.icon, 0, 0, 0, null_mut(), DI_NORMAL);
            GdiFlush();
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            DeleteDC(self.dc);
            DeleteObject(self.bitmap);
        }
    }
}

/// Puntatore del mouse, con la posizione relativa allo schermo catturato.
pub(super) struct Cursor {
    icon: HCURSOR,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Debug, PartialEq)]
enum Pointer {
    Real,
    Arrow,
    Nothing,
}

/// Cosa disegnare. Nascosto o soppresso (nessun mouse collegato, touch, un gioco che l'ha
/// catturato): la freccia standard, ma solo se chi controlla usa il mouse normale (`fallback`);
/// con il mouse da gioco (movimenti relativi) il puntatore nascosto è voluto.
fn pointer_choice(showing: bool, no_handle: bool, fallback: bool) -> Pointer {
    match (showing && !no_handle, fallback) {
        (true, _) => Pointer::Real,
        (false, true) => Pointer::Arrow,
        (false, false) => Pointer::Nothing,
    }
}

/// None se il puntatore è nascosto e non c'è da disegnare la freccia di riserva.
pub(super) fn cursor(area: Area) -> Option<Cursor> {
    unsafe {
        let mut ci: CURSORINFO = std::mem::zeroed();
        ci.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut ci) == 0 {
            return None;
        }
        let fallback = super::POINTER_FALLBACK.load(std::sync::atomic::Ordering::Relaxed);
        match pointer_choice(ci.flags & CURSOR_SHOWING != 0, ci.hCursor.is_null(), fallback) {
            Pointer::Real => {}
            Pointer::Arrow => {
                ci.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
                if ci.hCursor.is_null() {
                    return None;
                }
            }
            Pointer::Nothing => return None,
        }
        let mut icon: ICONINFO = std::mem::zeroed();
        if GetIconInfo(ci.hCursor, &mut icon) == 0 {
            return None;
        }
        let mut mask: BITMAP = std::mem::zeroed();
        GetObjectW(icon.hbmMask, std::mem::size_of::<BITMAP>() as i32, &mut mask as *mut _ as _);
        // Senza colori la maschera contiene due immagini, una sopra l'altra
        let h = if icon.hbmColor.is_null() { mask.bmHeight / 2 } else { mask.bmHeight };
        // GetIconInfo crea due bitmap da liberare
        DeleteObject(icon.hbmMask);
        DeleteObject(icon.hbmColor);
        Some(Cursor {
            icon: ci.hCursor,
            x: ci.ptScreenPos.x - area.x - icon.xHotspot as i32,
            y: ci.ptScreenPos.y - area.y - icon.yHotspot as i32,
            w: mask.bmWidth,
            h,
        })
    }
}

pub(super) struct GdiGrabber {
    screen: HDC,
    canvas: Canvas,
    area: Area,
}

impl GdiGrabber {
    pub fn new(area: Area) -> Option<Self> {
        let canvas = Canvas::new(area.w, area.h)?;
        Some(Self { screen: unsafe { GetDC(null_mut()) }, canvas, area })
    }

    pub fn grab(&mut self) -> Option<Shot<'_>> {
        let a = self.area;
        unsafe {
            if BitBlt(self.canvas.dc, 0, 0, a.w, a.h, self.screen, a.x, a.y, SRCCOPY | CAPTUREBLT) == 0 {
                return None;
            }
            if let Some(c) = cursor(a) {
                self.canvas.draw(&c);
            }
            GdiFlush();
        }
        Some(Shot { width: self.canvas.w, height: self.canvas.h, data: self.canvas.pixels() })
    }
}

impl Drop for GdiGrabber {
    fn drop(&mut self) {
        unsafe {
            ReleaseDC(null_mut(), self.screen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn puntatore_nascosto() {
        assert_eq!(pointer_choice(true, false, false), Pointer::Real);
        assert_eq!(pointer_choice(true, false, true), Pointer::Real);
        // nascosto o senza immagine: freccia solo con il mouse normale
        assert_eq!(pointer_choice(false, false, true), Pointer::Arrow);
        assert_eq!(pointer_choice(true, true, true), Pointer::Arrow);
        assert_eq!(pointer_choice(false, true, false), Pointer::Nothing);
    }

    /// La freccia di riserva si carica e ha una forma: è quella che si disegna sul PC remoto.
    #[test]
    fn freccia_di_riserva() {
        unsafe {
            let arrow = LoadCursorW(null_mut(), IDC_ARROW);
            assert!(!arrow.is_null());
            let mut icon: ICONINFO = std::mem::zeroed();
            assert!(GetIconInfo(arrow, &mut icon) != 0);
            DeleteObject(icon.hbmMask);
            DeleteObject(icon.hbmColor);
        }
    }
}
