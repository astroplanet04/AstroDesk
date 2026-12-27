//! Piccole integrazioni con il sistema: avvio automatico e istanza unica.

use std::fs::File;
use std::sync::OnceLock;

/// False se AstroDesk è già aperto. Due copie con lo stesso ID si ruberebbero
/// di continuo il posto sul relay. Il blocco sul file dura quanto il processo.
pub fn single_instance() -> bool {
    static LOCK: OnceLock<File> = OnceLock::new();
    let dir = crate::config::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let Ok(file) = File::options().create(true).truncate(false).write(true).open(dir.join("instance.lock"))
    else {
        return true;
    };
    // Dopo un aggiornamento la versione vecchia sta ancora chiudendo: si aspetta un po'
    let patient = std::env::args().any(|a| a == crate::update::AFTER_UPDATE);
    let mut tries = if patient { 50 } else { 0 };
    while file.try_lock().is_err() {
        if tries > 0 {
            tries -= 1;
            std::thread::sleep(std::time::Duration::from_millis(100));
            continue;
        }
        bring_to_front();
        return false;
    }
    let _ = LOCK.set(file);
    true
}

#[cfg(windows)]
fn bring_to_front() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };
    let title: Vec<u16> = "AstroDesk".encode_utf16().chain([0]).collect();
    unsafe {
        let window = FindWindowW(std::ptr::null(), title.as_ptr());
        if !window.is_null() {
            ShowWindow(window, SW_RESTORE);
            SetForegroundWindow(window);
        }
    }
}

#[cfg(not(windows))]
fn bring_to_front() {}

/// Mostra (in primo piano) o nasconde la finestra principale di questo processo.
#[cfg(windows)]
pub fn show_window(visible: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetForegroundWindow, ShowWindow, SW_HIDE, SW_RESTORE};
    let Some(window) = own_window() else { return };
    unsafe {
        if visible {
            ShowWindow(window, SW_RESTORE);
            SetForegroundWindow(window);
        } else {
            ShowWindow(window, SW_HIDE);
        }
    }
}

/// La finestra "AstroDesk" di questo processo. Per titolo soltanto si potrebbe prendere quella
/// di un'altra copia (con un'altra cartella dati, come nei test).
#[cfg(windows)]
fn own_window() -> Option<windows_sys::Win32::Foundation::HWND> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, GetWindowThreadProcessId,
    };
    unsafe extern "system" fn each(window: HWND, found: LPARAM) -> i32 {
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, &mut pid);
        if pid != std::process::id() {
            return 1;
        }
        let mut title = [0u16; 32];
        let n = GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32).max(0) as usize;
        if String::from_utf16_lossy(&title[..n]) == "AstroDesk" {
            *(found as *mut HWND) = window;
            return 0;
        }
        1
    }
    let mut found: HWND = std::ptr::null_mut();
    unsafe { EnumWindows(Some(each), &mut found as *mut HWND as LPARAM) };
    (!found.is_null()).then_some(found)
}

#[cfg(windows)]
mod autorun {
    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

    fn reg_output(args: &[&str]) -> Option<String> {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("reg")
            .args(args)
            .creation_flags(0x0800_0000) // niente finestra console
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    }

    fn reg(args: &[&str]) -> bool {
        reg_output(args).is_some()
    }

    pub fn get() -> bool {
        reg(&["query", RUN_KEY, "/v", "AstroDesk"])
    }

    /// Comando registrato, se c'è.
    pub fn command() -> Option<String> {
        reg_output(&["query", RUN_KEY, "/v", "AstroDesk"])
    }

    pub fn set(on: bool, exe: &str) -> bool {
        if on {
            let command = format!("\"{exe}\" {}", crate::BACKGROUND_ARG);
            reg(&["add", RUN_KEY, "/v", "AstroDesk", "/d", &command, "/f"])
        } else {
            reg(&["delete", RUN_KEY, "/v", "AstroDesk", "/f"])
        }
    }
}

/// Linux: file .desktop in ~/.config/autostart. macOS: LaunchAgent dell'utente.
#[cfg(not(windows))]
mod autorun {
    use std::path::PathBuf;

    fn file() -> PathBuf {
        let home = crate::config::home_dir();
        if cfg!(target_os = "macos") {
            home.join("Library/LaunchAgents/com.astroplanet04.astrodesk.plist")
        } else {
            let config =
                std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or(home.join(".config"));
            config.join("autostart/astrodesk.desktop")
        }
    }

    pub fn get() -> bool {
        file().exists()
    }

    pub fn command() -> Option<String> {
        std::fs::read_to_string(file()).ok()
    }

    pub fn set(on: bool, exe: &str) -> bool {
        let path = file();
        if !on {
            return std::fs::remove_file(&path).is_ok() || !path.exists();
        }
        let text = if cfg!(target_os = "macos") {
            let exe = exe.replace('&', "&amp;").replace('<', "&lt;");
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
                 \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n\
                 <key>Label</key><string>com.astroplanet04.astrodesk</string>\n\
                 <key>ProgramArguments</key><array><string>{exe}</string><string>{arg}</string></array>\n\
                 <key>RunAtLoad</key><true/>\n</dict></plist>\n",
                arg = crate::BACKGROUND_ARG
            )
        } else {
            let exe = exe.replace('\\', "\\\\").replace('"', "\\\"");
            format!(
                "[Desktop Entry]\nType=Application\nName=AstroDesk\nExec=\"{exe}\" {}\nX-GNOME-Autostart-enabled=true\n",
                crate::BACKGROUND_ARG
            )
        };
        path.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok())
            && std::fs::write(&path, text).is_ok()
    }
}

pub fn autostart() -> bool {
    autorun::get()
}

/// L'avvio automatico c'è ma è di una versione che apriva la finestra: va riscritto.
pub fn autostart_needs_update() -> bool {
    autorun::command().is_some_and(|c| !c.contains(crate::BACKGROUND_ARG))
}

pub fn set_autostart(on: bool) -> bool {
    // Da AppImage l'exe vive in una cartella temporanea: conta il file .AppImage
    let exe = std::env::var_os("APPIMAGE")
        .map(std::path::PathBuf::from)
        .ok_or(())
        .or_else(|_| std::env::current_exe());
    match exe {
        Ok(exe) => autorun::set(on, &exe.to_string_lossy()),
        Err(_) => !on && autorun::set(false, ""),
    }
}
