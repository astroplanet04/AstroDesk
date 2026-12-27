//! Configurazione salvata nella cartella dati del sistema (o in ASTRODESK_DATA).

use rand::{rngs::OsRng, Rng};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const MAX_RECENTS: usize = 12;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Recent {
    pub target: String,
    /// nome scelto dall'utente (vuoto = mostra l'indirizzo)
    pub name: String,
    /// secondi dal 1970
    pub last: u64,
    /// password salvata, cifrata come quella fissa (vuota = non salvata)
    #[serde(default)]
    pub secret: String,
    /// la password salvata è la chiave di accesso sempre attivo data da quel PC
    #[serde(default)]
    pub trusted: bool,
}

/// Dispositivo a cui questo PC ha dato l'accesso sempre attivo: entra senza conferma con la
/// sua chiave, finché non viene revocato.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct TrustedDevice {
    /// 16 cifre esadecimali, mandate in chiaro all'inizio dell'handshake
    pub id: String,
    pub name: String,
    /// secondi dal 1970
    pub added: u64,
    /// ultimo accesso (0 = mai)
    pub last: u64,
    /// chiave in chiaro: solo in memoria
    #[serde(skip_serializing)]
    pub key: String,
    /// la stessa chiave cifrata come la password fissa
    pub secret: String,
}

impl Recent {
    /// Password salvata in chiaro, se c'è.
    pub fn password(&self) -> Option<String> {
        reveal(&self.secret)
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Config {
    pub id: String,
    pub token: String,
    /// indirizzo del relay, es. "relay.miodominio.it" (vuoto = solo connessioni dirette)
    pub relay: String,
    /// password fissa per l'accesso non presidiato (vuota = disattivata).
    /// In chiaro solo in memoria; si legge ancora dal file della versione 1.0
    #[serde(skip_serializing)]
    pub fixed_password: String,
    /// la stessa password cifrata con DPAPI: la apre solo questo utente Windows
    pub fixed_secret: String,
    pub direct: bool,
    pub direct_port: u16,
    pub allow_input: bool,
    pub allow_clipboard: bool,
    pub allow_files: bool,
    pub recents: Vec<Recent>,
    /// versione per cui è stato spuntato "non mostrare più": vale solo per quella,
    /// quindi una release successiva fa ricomparire il banner
    pub hide_update: String,
    /// chiedere conferma quando qualcuno entra con la password temporanea
    pub ask_approval: bool,
    /// "" = lingua del sistema, "it", "en"
    pub language: String,
    /// chiudere la finestra la nasconde nell'area di notifica
    pub keep_in_tray: bool,
    /// tentare il collegamento diretto P2P (rivela l'IP pubblico all'altro PC)
    pub p2p: bool,
    /// dispositivi con accesso sempre attivo
    pub trusted: Vec<TrustedDevice>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            id: new_id(),
            token: format!("{:032x}", OsRng.gen::<u128>()),
            relay: String::new(),
            fixed_password: String::new(),
            fixed_secret: String::new(),
            direct: true,
            direct_port: astro_protocol::DIRECT_PORT,
            allow_input: true,
            allow_clipboard: true,
            allow_files: true,
            recents: Vec::new(),
            hide_update: String::new(),
            ask_approval: true,
            language: String::new(),
            keep_in_tray: true,
            p2p: true,
            trusted: Vec::new(),
        }
    }
}

pub fn new_id() -> String {
    OsRng.gen_range(100_000_000u32..1_000_000_000).to_string()
}

/// Password temporanea senza caratteri ambigui (0/o, 1/l).
pub fn new_password() -> String {
    const CHARS: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";
    (0..8).map(|_| CHARS[OsRng.gen_range(0..CHARS.len())] as char).collect()
}

pub fn now() -> u64 {
    std::time::UNIX_EPOCH.elapsed().map(|d| d.as_secs()).unwrap_or(0)
}

pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("ASTRODESK_DATA") {
        return dir.into();
    }
    let var = |name| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let home = var("HOME").unwrap_or_else(|| ".".into());
    if cfg!(windows) {
        var("APPDATA").unwrap_or_else(|| ".".into()).join("AstroDesk")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support/AstroDesk")
    } else {
        var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")).join("astrodesk")
    }
}

/// Cartella personale dell'utente.
pub fn home_dir() -> PathBuf {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name).map(PathBuf::from).unwrap_or_else(|| ".".into())
}

/// Cifra (o decifra) con la chiave dell'utente Windows.
#[cfg(windows)]
fn dpapi(data: &[u8], protect: bool) -> Option<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
        let flags = CRYPTPROTECT_UI_FORBIDDEN;
        let ok = if protect {
            CryptProtectData(&input, null(), null(), null(), null(), flags, &mut out)
        } else {
            CryptUnprotectData(&input, null_mut(), null(), null(), null(), flags, &mut out)
        };
        if ok == 0 || out.pbData.is_null() {
            return None;
        }
        let result = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Some(result)
    }
}

/// Su Linux e macOS il file di configurazione è leggibile solo dal proprietario (0600),
/// come per le chiavi SSH; il contenuto resta invariato.
#[cfg(not(windows))]
fn dpapi(data: &[u8], _protect: bool) -> Option<Vec<u8>> {
    Some(data.to_vec())
}

/// Segreto da salvare nel file (DPAPI su Windows); vuoto se il testo è vuoto.
pub fn protect(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    dpapi(text.as_bytes(), true).map(|d| d.iter().map(|b| format!("{b:02x}")).collect()).unwrap_or_default()
}

/// Contrario di `protect`.
pub fn reveal(secret: &str) -> Option<String> {
    if secret.is_empty() {
        return None;
    }
    from_hex(secret).and_then(|d| dpapi(&d, false)).and_then(|d| String::from_utf8(d).ok())
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digits: Option<Vec<u8>> = text.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect();
    Some(digits?.chunks(2).map(|p| p.iter().fold(0, |n, d| n << 4 | d)).collect())
}

impl Config {
    pub fn load() -> Self {
        let path = data_dir().join("config.json");
        let mut cfg = Self::default();
        if let Ok(text) = std::fs::read_to_string(&path) {
            match serde_json::from_str(&text) {
                Ok(c) => cfg = c,
                // File rovinato: se ne tiene una copia invece di perderlo
                Err(_) => drop(std::fs::rename(&path, path.with_extension("json.bak"))),
            }
        }
        if !cfg.fixed_secret.is_empty() {
            cfg.fixed_password = reveal(&cfg.fixed_secret).unwrap_or_default();
        }
        for d in &mut cfg.trusted {
            d.key = reveal(&d.secret).unwrap_or_default();
        }
        // Una chiave che non si apre (file copiato da un altro utente) non serve a nessuno
        cfg.trusted.retain(|d| d.key.len() >= 16 && d.id.len() == 16);
        if cfg.id.len() != 9 || !cfg.id.bytes().all(|b| b.is_ascii_digit()) {
            cfg.id = new_id();
        }
        cfg.save();
        cfg
    }

    /// Cifra i segreti nei campi che finiscono nel file.
    fn seal_secrets(&mut self) {
        self.fixed_secret = protect(&self.fixed_password);
        for d in &mut self.trusted {
            d.secret = protect(&d.key);
        }
    }

    pub fn save(&mut self) {
        self.seal_secrets();
        let dir = data_dir();
        let _ = std::fs::create_dir_all(&dir);
        // Prima un file temporaneo: un'interruzione non lascia la configurazione a metà
        let tmp = dir.join("config.json.tmp");
        let text = serde_json::to_string_pretty(self).unwrap_or_default();
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let written = options.open(&tmp).and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes()));
        if written.is_ok() {
            let _ = std::fs::rename(&tmp, dir.join("config.json"));
        }
    }

    /// Mette il PC in cima ai recenti, conservando il nome già scelto.
    /// `password`: Some = salvala, None = lascia com'era.
    pub fn remember(&mut self, target: &str, password: Option<&str>) {
        let old = self.recents.iter().position(|r| r.target == target).map(|i| self.recents.remove(i));
        let (name, old_secret, old_trusted) = old.map(|r| (r.name, r.secret, r.trusted)).unwrap_or_default();
        let trusted = password.map_or(old_trusted, |p| p.starts_with(astro_protocol::TRUST_PREFIX));
        let secret = password.map(protect).unwrap_or(old_secret);
        self.recents.insert(0, Recent { target: target.into(), name, last: now(), secret, trusted });
        self.recents.truncate(MAX_RECENTS);
    }

    /// Nuovo dispositivo fidato; ritorna la chiave completa da consegnargli.
    pub fn add_trusted(&mut self, name: &str) -> String {
        const CHARS: &[u8] = b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
        let id = format!("{:016x}", OsRng.gen::<u64>());
        // 40 caratteri da 56: oltre 230 bit, impossibili da indovinare
        let key: String = (0..40).map(|_| CHARS[OsRng.gen_range(0..CHARS.len())] as char).collect();
        let token = astro_protocol::trust_token(&id, &key);
        let name = name.trim().chars().take(80).collect();
        self.trusted.push(TrustedDevice { id, name, added: now(), last: 0, key, secret: String::new() });
        token
    }

    /// Chiave del dispositivo fidato con questo identificativo.
    pub fn trusted_key(&self, id: &[u8; 8]) -> Option<String> {
        let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
        self.trusted.iter().find(|d| d.id == hex).map(|d| d.key.clone())
    }

    /// Identificativo di una chiave completa (quella data con `add_trusted`).
    pub fn trusted_id(token: &str) -> Option<String> {
        astro_protocol::parse_trust(token).map(|(id, _)| id.iter().map(|b| format!("{b:02x}")).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn password_fissa_cifrata_e_recuperabile() {
        let secret = dpapi("pàssword".as_bytes(), true).unwrap();
        assert!(!secret.windows(4).any(|w| w == b"word"));
        let hex: String = secret.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(dpapi(&from_hex(&hex).unwrap(), false).unwrap(), "pàssword".as_bytes());
        assert!(from_hex("zz").is_none());
    }

    #[test]
    fn password_in_chiaro_mai_salvata() {
        let c = Config { fixed_password: "segretissima".into(), ..Config::default() };
        assert!(!serde_json::to_string(&c).unwrap().contains("segretissima"));
        // il formato 1.0 si legge ancora
        let old: Config =
            serde_json::from_str(r#"{"id":"123456789","fixed_password":"vecchia-pw"}"#).unwrap();
        assert_eq!(old.fixed_password, "vecchia-pw");
        assert!(old.allow_input);
    }

    #[test]
    fn dispositivi_fidati() {
        let mut c = Config::default();
        let token = c.add_trusted("  Portatile di Astro  ");
        let id = Config::trusted_id(&token).unwrap();
        let (raw, key) = astro_protocol::parse_trust(&token).unwrap();
        assert_eq!(c.trusted_key(&raw).as_deref(), Some(key));
        assert_eq!(
            (c.trusted[0].id.as_str(), c.trusted[0].name.as_str()),
            (id.as_str(), "Portatile di Astro")
        );
        assert!(c.trusted_key(&[0; 8]).is_none());
        // la chiave non finisce mai in chiaro nel file
        c.seal_secrets();
        let json = serde_json::to_string(&c).unwrap();
        assert!(!json.contains(key));
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(reveal(&back.trusted[0].secret).as_deref(), Some(key));
        // nei recenti la chiave si riconosce
        c.remember("123456789", Some(&token));
        assert!(c.recents[0].trusted);
        c.remember("123456789", None);
        assert!(c.recents[0].trusted);
        c.remember("123456789", Some("password-normale"));
        assert!(!c.recents[0].trusted);
    }

    #[test]
    fn recenti_senza_doppioni() {
        let mut c = Config::default();
        c.remember("a", Some("pw-salvata"));
        c.recents[0].name = "Ufficio".into();
        for i in 0..5 {
            c.remember(&i.to_string(), None);
        }
        c.remember("a", None);
        assert_eq!(c.recents[0].password().as_deref(), Some("pw-salvata"));
        assert_eq!((c.recents[0].name.as_str(), c.recents.len()), ("Ufficio", 6));
        for i in 0..50 {
            c.remember(&i.to_string(), None);
        }
        assert_eq!(c.recents.len(), MAX_RECENTS);
    }
}
