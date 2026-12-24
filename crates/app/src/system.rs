//! Piccole integrazioni con Windows: avvio automatico e istanza unica.

use std::ptr::null;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE};

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// False se AstroDesk è già aperto: in quel caso porta avanti quella finestra.
/// Due copie con lo stesso ID si ruberebbero di continuo il posto sul relay.
pub fn single_instance() -> bool {
    // Il nome dipende dalla cartella dati, così profili diversi convivono
    let dir = crate::config::data_dir().to_string_lossy().to_lowercase().replace('\\', "/");
    unsafe {
        // L'handle resta aperto fino alla fine del processo
        let handle = CreateMutexW(null(), 0, wide(&format!("Local\\AstroDesk:{dir}")).as_ptr());
        if handle.is_null() || GetLastError() != ERROR_ALREADY_EXISTS {
            return true;
        }
        let window = FindWindowW(null(), wide("AstroDesk").as_ptr());
        if !window.is_null() {
            ShowWindow(window, SW_RESTORE);
            SetForegroundWindow(window);
        }
        false
    }
}

fn reg(args: &[&str]) -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("reg")
        .args(args)
        .creation_flags(0x0800_0000) // niente finestra console
        .output()
        .is_ok_and(|o| o.status.success())
}

pub fn autostart() -> bool {
    reg(&["query", RUN_KEY, "/v", "AstroDesk"])
}

pub fn set_autostart(on: bool) -> bool {
    if !on {
        return reg(&["delete", RUN_KEY, "/v", "AstroDesk", "/f"]);
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    reg(&["add", RUN_KEY, "/v", "AstroDesk", "/d", &format!("\"{}\"", exe.display()), "/f"])
}
