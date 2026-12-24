//! Trasferimento file, uguale nelle due direzioni, ed elenco delle cartelle.

use astro_protocol::{Entry, Msg, SecureWriter};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

const CHUNK: usize = 64 * 1024;
const MAX_ENTRIES: usize = 5000;

struct Incoming {
    file: File,
    path: PathBuf,
    name: String,
    size: u64,
    left: u64,
}

/// Riceve un file alla volta dentro `dir`. Un file incompleto viene eliminato.
pub struct Receiver {
    dir: PathBuf,
    current: Option<Incoming>,
}

impl Receiver {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, current: None }
    }

    pub fn start(&mut self, name: &str, size: u64) -> io::Result<()> {
        self.discard();
        let (file, path) = create_download(&self.dir, name)?;
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.current = Some(Incoming { file, path, name, size, left: size });
        Ok(())
    }

    /// Ritorna nome e percentuale, None se non c'è un trasferimento in corso.
    pub fn chunk(&mut self, data: &[u8]) -> io::Result<Option<(String, u64)>> {
        let Some(f) = self.current.as_mut() else { return Ok(None) };
        // Non si scrive oltre la dimensione dichiarata
        let result = if data.len() as u64 > f.left {
            Err(io::Error::other("dimensione non valida"))
        } else {
            f.file.write_all(data)
        };
        if let Err(e) = result {
            self.discard();
            return Err(e);
        }
        f.left -= data.len() as u64;
        Ok(Some((f.name.clone(), (f.size - f.left) * 100 / f.size.max(1))))
    }

    /// Percorso del file finito, None se era incompleto.
    pub fn end(&mut self) -> Option<PathBuf> {
        if self.current.as_ref().is_some_and(|f| f.left == 0) {
            return self.current.take().map(|f| f.path);
        }
        self.discard();
        None
    }

    fn discard(&mut self) {
        if let Some(f) = self.current.take() {
            drop(f.file);
            let _ = std::fs::remove_file(f.path);
        }
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.discard();
    }
}

/// Spedisce un file; `progress` riceve la percentuale.
pub fn send_file(
    writer: &Mutex<SecureWriter>,
    path: &Path,
    alive: &AtomicBool,
    mut progress: impl FnMut(&str, u64),
) -> io::Result<String> {
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("si possono inviare solo file, non cartelle"));
    }
    let size = meta.len();
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let put = |m: Msg| writer.lock().unwrap().send(&m);
    put(Msg::FileStart { name: name.clone(), size })?;
    let mut buf = vec![0u8; CHUNK];
    let mut sent = 0u64;
    while sent < size {
        if !alive.load(Ordering::SeqCst) {
            return Err(io::Error::other("sessione chiusa"));
        }
        // Legge al massimo quanto dichiarato, anche se il file cresce
        let max = buf.len().min((size - sent) as usize);
        let n = match file.read(&mut buf[..max]) {
            Ok(0) => Err(io::Error::other("il file si è accorciato durante l'invio")),
            other => other,
        };
        let n = match n {
            Ok(n) => n,
            Err(e) => {
                // FileEnd anticipato: chi riceve scarta il file a metà
                put(Msg::FileEnd)?;
                return Err(e);
            }
        };
        put(Msg::FileChunk(buf[..n].to_vec()))?;
        sent += n as u64;
        progress(&name, sent * 100 / size);
        std::thread::yield_now();
    }
    put(Msg::FileEnd)?;
    Ok(name)
}

/// Tiene solo il nome (niente percorsi) e non sovrascrive file esistenti.
pub fn create_download(dir: &Path, name: &str) -> io::Result<(File, PathBuf)> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut clean: String =
        base.chars().map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c }).collect();
    clean = clean.trim_end_matches(['.', ' ']).to_string();
    let device = clean.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&device.as_str())
        || (device.chars().count() == 4 && (device.starts_with("COM") || device.starts_with("LPT")));
    if clean.is_empty() || reserved {
        clean = format!("file_{clean}");
    }
    std::fs::create_dir_all(dir)?;
    let (stem, ext) = match clean.rfind('.') {
        Some(i) if i > 0 => clean.split_at(i),
        _ => (clean.as_str(), ""),
    };
    for n in 0..1000 {
        let candidate = if n == 0 { clean.clone() } else { format!("{stem} ({n}){ext}") };
        let path = dir.join(candidate);
        match File::options().write(true).create_new(true).open(&path) {
            Ok(f) => return Ok((f, path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("troppi file con lo stesso nome"))
}

/// Punti di partenza: i dischi su Windows, la cartella personale e "/" altrove.
#[cfg(windows)]
fn roots() -> Vec<String> {
    let mask = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
    (0..26u8).filter(|i| mask & (1 << i) != 0).map(|i| format!("{}:\\", (b'A' + i) as char)).collect()
}

#[cfg(not(windows))]
fn roots() -> Vec<String> {
    vec![crate::config::home_dir().to_string_lossy().into_owned(), "/".into()]
}

/// Contenuto di una cartella; percorso vuoto = elenco dei dischi.
pub fn list_dir(path: &str) -> io::Result<Vec<Entry>> {
    if path.is_empty() {
        return Ok(roots().into_iter().map(|name| Entry { name, dir: true, size: 0 }).collect());
    }
    let mut list: Vec<Entry> = std::fs::read_dir(path)?
        .flatten()
        .take(MAX_ENTRIES)
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some(Entry { name: e.file_name().into_string().ok()?, dir: meta.is_dir(), size: meta.len() })
        })
        .collect();
    list.sort_by_key(|e| (!e.dir, e.name.to_lowercase()));
    Ok(list)
}
