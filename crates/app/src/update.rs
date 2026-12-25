//! Aggiornamenti: controlla l'ultima release su GitHub, scarica il file giusto per il
//! sistema, ne verifica lo SHA-256 e sostituisce il programma.
//! Le richieste passano per `curl`, presente in Windows 10+, macOS e Linux.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

const API: &str = "https://api.github.com/repos/astroplanet04/AstroDesk/releases/latest";
/// Argomento con cui si riavvia il programma appena aggiornato.
pub const AFTER_UPDATE: &str = "--after-update";

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    /// indirizzo del file per questo sistema
    pub asset: String,
    pub sums: String,
    pub page: String,
}

/// Nome del file della release per il sistema in uso.
pub fn asset_name() -> &'static str {
    if cfg!(windows) {
        "AstroDesk-windows-x86_64.exe"
    } else if cfg!(target_os = "macos") {
        "AstroDesk-macos-universal.zip"
    } else {
        "AstroDesk-linux-x86_64.tar.gz"
    }
}

/// "1.10.0" > "1.9.2"; ignora una "v" iniziale.
pub fn newer(candidate: &str, current: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.trim().trim_start_matches('v').split('.').map(|p| p.parse().unwrap_or(0)).collect()
    };
    parse(candidate) > parse(current)
}

fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new("curl");
    cmd.args(["-fsSL", "--max-time", "300", "-A", "AstroDesk-updater"]).args(args);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // niente console
    let out = cmd.output().map_err(|e| format!("curl non disponibile: {e}"))?;
    if !out.status.success() {
        return Err(format!("download fallito ({})", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(out.stdout)
}

/// Legge la risposta dell'API delle release di GitHub.
pub fn parse_release(json: &str) -> Option<Release> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let url = |name: &str| {
        v["assets"].as_array()?.iter().find(|a| a["name"] == name)?["browser_download_url"]
            .as_str()
            .map(String::from)
    };
    Some(Release {
        version: v["tag_name"].as_str()?.trim_start_matches('v').to_string(),
        asset: url(asset_name())?,
        sums: url("SHA256SUMS.txt")?,
        page: v["html_url"].as_str().unwrap_or_default().to_string(),
    })
}

/// Ultima release; ASTRODESK_UPDATE_URL permette di provarla con un server locale.
pub fn latest() -> Result<Release, String> {
    let api = std::env::var("ASTRODESK_UPDATE_URL").unwrap_or_else(|_| API.into());
    let body = curl(&[&api])?;
    parse_release(&String::from_utf8_lossy(&body)).ok_or_else(|| "risposta non valida".into())
}

/// Scarica il file nella cartella `dir` e controlla che lo SHA-256 sia quello pubblicato.
pub fn download(release: &Release, dir: &Path) -> Result<PathBuf, String> {
    let sums = String::from_utf8_lossy(&curl(&[&release.sums])?).into_owned();
    let expected = sums
        .lines()
        .find_map(|l| {
            l.split_once(char::is_whitespace)
                .filter(|(_, n)| n.trim().trim_start_matches('*') == asset_name())
        })
        .map(|(h, _)| h.to_ascii_lowercase())
        .ok_or("checksum mancante nella release")?;
    let data = curl(&[&release.asset])?;
    let got: String = Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
    if got != expected {
        return Err("il file scaricato non corrisponde al checksum".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(asset_name());
    std::fs::write(&path, data).map_err(|e| e.to_string())?;
    Ok(path)
}

fn run(cmd: &mut Command) -> Result<(), String> {
    let status = cmd.status().map_err(|e| e.to_string())?;
    status.success().then_some(()).ok_or_else(|| format!("{cmd:?} non riuscito"))
}

/// Mette `new` al posto di `target`; il vecchio resta come `.old` e si cancella al prossimo avvio.
/// Funziona anche se `target` è in esecuzione: lo si rinomina, non lo si sovrascrive.
pub fn replace(target: &Path, new: &Path) -> Result<(), String> {
    let old = old_path(target);
    let _ = remove_any(&old);
    std::fs::rename(target, &old).map_err(|e| format!("impossibile sostituire il programma: {e}"))?;
    let moved = std::fs::rename(new, target).or_else(|_| copy_any(new, target)).map_err(|e| e.to_string());
    if moved.is_err() {
        // Si rimette a posto la versione di prima
        let _ = std::fs::rename(&old, target);
    }
    moved
}

fn old_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    target.with_file_name(name)
}

fn remove_any(p: &Path) -> std::io::Result<()> {
    if p.is_dir() {
        std::fs::remove_dir_all(p)
    } else {
        std::fs::remove_file(p)
    }
}

fn copy_any(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        run(Command::new("cp").arg("-R").arg(from).arg(to)).map_err(std::io::Error::other)
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

/// Cosa va sostituito: l'eseguibile, oppure l'intera AstroDesk.app su macOS.
fn install_target() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.canonicalize().unwrap_or(exe);
    // Su Windows canonicalize aggiunge "\\?\": lo si toglie per i percorsi normali
    let exe = match exe.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(plain) if !plain.starts_with("UNC") => PathBuf::from(plain),
        _ => exe,
    };
    if cfg!(target_os = "macos") {
        if let Some(app) = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")) {
            return Ok(app.to_path_buf());
        }
    }
    Ok(exe)
}

/// Pagina della release per chi non può aggiornarsi da solo.
pub const RELEASES_PAGE: &str = "https://github.com/astroplanet04/AstroDesk/releases/latest";

/// False se l'app non può sostituire sé stessa: AppImage, pacchetto .deb o installazione per
/// tutti gli utenti (cartella senza permesso di scrittura). Allora si apre la pagina della release.
pub fn can_self_update() -> bool {
    if std::env::var_os("APPIMAGE").is_some() {
        return false;
    }
    let Ok(target) = install_target() else { return false };
    let Some(dir) = target.parent() else { return false };
    let probe = dir.join(format!(".astrodesk-probe-{}", std::process::id()));
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// Apre la pagina della release nel browser.
pub fn open_releases_page() {
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", RELEASES_PAGE]);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(RELEASES_PAGE);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(RELEASES_PAGE);
        c
    };
    let _ = cmd.spawn();
}

/// Scarica, verifica e installa. Ritorna il comando che avvia la nuova versione.
pub fn install(release: &Release) -> Result<Command, String> {
    install_to(release, &install_target()?)
}

/// Come `install`, ma su un percorso scelto (usato dalle prove).
pub fn install_to(release: &Release, target: &Path) -> Result<Command, String> {
    let target = target.to_path_buf();
    let work = std::env::temp_dir().join(format!("astrodesk-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let file = download(release, &work)?;
    let new = if cfg!(windows) {
        file
    } else if cfg!(target_os = "macos") {
        run(Command::new("ditto").args(["-x", "-k"]).arg(&file).arg(&work))?;
        work.join("AstroDesk.app")
    } else {
        run(Command::new("tar").arg("-xzf").arg(&file).arg("-C").arg(&work))?;
        work.join("AstroDesk").join("astrodesk")
    };
    if !new.exists() {
        return Err("pacchetto dell'aggiornamento incompleto".into());
    }
    replace(&target, &new)?;
    let _ = std::fs::remove_dir_all(&work);
    let mut cmd = if cfg!(target_os = "macos") && target.extension().is_some_and(|e| e == "app") {
        let mut c = Command::new("open");
        c.arg("-n").arg(&target).args(["--args", AFTER_UPDATE]);
        c
    } else {
        let mut c = Command::new(&target);
        c.arg(AFTER_UPDATE);
        c
    };
    cmd.current_dir(target.parent().unwrap_or(Path::new(".")));
    Ok(cmd)
}

/// Cancella i resti dell'aggiornamento precedente.
pub fn cleanup() {
    if let Ok(target) = install_target() {
        let _ = remove_any(&old_path(&target));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confronto_versioni() {
        assert!(newer("1.2.1", "1.2.0"));
        assert!(newer("v1.10.0", "1.9.9"));
        assert!(newer("2.0", "1.99.99"));
        assert!(!newer("1.2.0", "1.2.0"));
        assert!(!newer("1.1.9", "1.2.0"));
    }

    #[test]
    fn risposta_github() {
        let json = format!(
            r#"{{"tag_name":"v1.3.0","html_url":"https://x/r","assets":[
            {{"name":"{}","browser_download_url":"https://x/a"}},
            {{"name":"SHA256SUMS.txt","browser_download_url":"https://x/s"}}]}}"#,
            asset_name()
        );
        let r = parse_release(&json).unwrap();
        assert_eq!(
            (r.version.as_str(), r.asset.as_str(), r.sums.as_str()),
            ("1.3.0", "https://x/a", "https://x/s")
        );
        assert!(parse_release(r#"{"tag_name":"v1.3.0","assets":[]}"#).is_none());
    }

    #[test]
    fn sostituzione_con_ripristino() {
        let dir = std::env::temp_dir().join(format!("astrodesk-replace-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (target, new) = (dir.join("app.bin"), dir.join("nuovo.bin"));
        std::fs::write(&target, "vecchio").unwrap();
        std::fs::write(&new, "nuovo").unwrap();
        replace(&target, &new).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "nuovo");
        assert_eq!(std::fs::read_to_string(dir.join("app.bin.old")).unwrap(), "vecchio");
        // file nuovo mancante: il programma di prima resta al suo posto
        assert!(replace(&target, &dir.join("non-esiste")).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "nuovo");
        let _ = std::fs::remove_dir_all(dir);
    }
}
