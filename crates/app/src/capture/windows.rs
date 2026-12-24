//! Cattura dello schermo su Windows con GDI.

use super::{Area, Shot};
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

    /// Pixel BGRA; None se lo schermo non è accessibile (UAC, blocco).
    pub fn grab(&mut self) -> Option<Shot<'_>> {
        let a = self.area;
        unsafe {
            if BitBlt(self.mem, 0, 0, a.w, a.h, self.screen, a.x, a.y, SRCCOPY | CAPTUREBLT) == 0 {
                return None;
            }
            self.draw_cursor();
            GdiFlush();
            let data = std::slice::from_raw_parts(self.bits, (a.w * a.h * 4) as usize);
            Some(Shot { width: a.w as usize, height: a.h as usize, data })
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
