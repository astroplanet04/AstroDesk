//! Windows: iniezione con SendInput e hook della tastiera (cattura anche Win e Alt+Tab).

use crate::capture::Area;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Marca gli input iniettati da noi, così l'hook non li rimanda (niente loop).
const MARK: usize = 0x4153_5452;

fn send(input: INPUT) {
    unsafe {
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

fn mouse(dx: i32, dy: i32, data: i32, flags: u32) {
    send(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: MARK },
        },
    });
}

fn key(scan: u16, extended: bool, down: bool) {
    let mut flags = KEYEVENTF_SCANCODE;
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    send(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: 0, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: MARK },
        },
    });
}

/// Ricorda cosa è premuto, così a fine sessione non restano tasti incastrati.
#[derive(Default)]
pub struct Injector {
    keys: HashSet<(u16, bool)>,
    buttons: HashSet<u8>,
}

impl Injector {
    /// x,y vanno da 0 a 65535 sul monitor `area`.
    pub fn move_to(&self, area: Area, x: u16, y: u16) {
        unsafe {
            let px = area.x + (x as i64 * (area.w as i64 - 1) / 65535) as i32;
            let py = area.y + (y as i64 * (area.h as i64 - 1) / 65535) as i32;
            let (vx, vy) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2) as i64;
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2) as i64;
            // Arrotondamento per eccesso: altrimenti il cursore finisce un pixel indietro
            let ax = (((px - vx) as i64 * 65535 + vw - 2) / (vw - 1)) as i32;
            let ay = (((py - vy) as i64 * 65535 + vh - 2) / (vh - 1)) as i32;
            mouse(ax, ay, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK);
        }
    }

    /// Spostamento relativo: i giochi con input "raw" lo ricevono così com'è, senza accelerazione.
    pub fn move_by(&self, dx: i32, dy: i32) {
        if dx != 0 || dy != 0 {
            mouse(dx, dy, 0, MOUSEEVENTF_MOVE);
        }
    }

    pub fn button(&mut self, button: u8, down: bool) {
        let flags = match (button, down) {
            (0, true) => MOUSEEVENTF_LEFTDOWN,
            (0, false) => MOUSEEVENTF_LEFTUP,
            (1, true) => MOUSEEVENTF_RIGHTDOWN,
            (1, false) => MOUSEEVENTF_RIGHTUP,
            (2, true) => MOUSEEVENTF_MIDDLEDOWN,
            (2, false) => MOUSEEVENTF_MIDDLEUP,
            _ => return,
        };
        if down {
            self.buttons.insert(button);
        } else {
            self.buttons.remove(&button);
        }
        mouse(0, 0, 0, flags);
    }

    pub fn wheel(&self, dx: i32, dy: i32) {
        if dy != 0 {
            mouse(0, 0, dy.clamp(-1200, 1200), MOUSEEVENTF_WHEEL);
        }
        if dx != 0 {
            mouse(0, 0, dx.clamp(-1200, 1200), MOUSEEVENTF_HWHEEL);
        }
    }

    pub fn key(&mut self, scan: u16, extended: bool, down: bool) {
        if down {
            self.keys.insert((scan, extended));
        } else {
            self.keys.remove(&(scan, extended));
        }
        key(scan, extended, down);
    }

    pub fn release_all(&mut self) {
        for (scan, ext) in std::mem::take(&mut self.keys) {
            key(scan, ext, false);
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

// ---- Hook tastiera: cattura anche Win, Alt+Tab ecc. mentre si controlla ----

use super::CAPTURE;
static SINK: Mutex<Option<Sender<(u16, bool, bool)>>> = Mutex::new(None);

unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && CAPTURE.load(Ordering::Relaxed) {
        let k = &*(lparam as *const KBDLLHOOKSTRUCT);
        // La finestra in primo piano deve essere nostra
        let mut pid = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
        if pid == std::process::id() {
            let down = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let scan = (k.scanCode & 0xFF) as u16;
            if scan != 0 && k.dwExtraInfo != MARK {
                if let Some(tx) = SINK.lock().unwrap().as_ref() {
                    let _ = tx.send((scan, k.flags & LLKHF_EXTENDED != 0, down));
                    return 1; // non passare il tasto al PC locale
                }
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

/// Avvia (una volta) il thread dell'hook e imposta dove mandare i tasti.
pub fn keyboard_sink(tx: Sender<(u16, bool, bool)>) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    *SINK.lock().unwrap() = Some(tx);
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| unsafe {
        let h = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), GetModuleHandleW(std::ptr::null()), 0);
        if h.is_null() {
            return;
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {}
        UnhookWindowsHookEx(h);
    });
}
