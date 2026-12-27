//! Lingua dell'interfaccia: italiano (testi nel codice) o inglese (tabella qui sotto).

use std::fmt::Display;
use std::sync::atomic::{AtomicBool, Ordering};

static ENGLISH: AtomicBool = AtomicBool::new(false);

/// "it", "en" oppure "" per la lingua del sistema.
pub fn set(code: &str) {
    let english = match code {
        "it" => false,
        "en" => true,
        _ => !system_is_italian(),
    };
    ENGLISH.store(english, Ordering::Relaxed);
}

pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

#[cfg(windows)]
fn system_is_italian() -> bool {
    // Lingua primaria 0x10 = italiano
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    id & 0x3FF == 0x10
}

#[cfg(not(windows))]
fn system_is_italian() -> bool {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))
        .is_some_and(|l| l.starts_with("it"))
}

/// Testo fisso tradotto.
pub fn t(it: &'static str) -> &'static str {
    if !english() {
        return it;
    }
    TEXTS.iter().find(|(i, _)| *i == it).map_or(it, |(_, e)| e)
}

/// Testo con "{}" riempiti in ordine.
pub fn fill(template: &'static str, args: &[&dyn Display]) -> String {
    let mut out = String::new();
    let mut rest = t(template);
    for a in args {
        let Some(i) = rest.find("{}") else { break };
        out.push_str(&rest[..i]);
        out.push_str(&a.to_string());
        rest = &rest[i + 2..];
    }
    out.push_str(rest);
    out
}

/// Messaggi che arrivano a runtime (errori, avvisi del PC remoto): frase intera o prefisso.
pub fn dynamic(text: &str) -> String {
    if !english() {
        return text.to_string();
    }
    if let Some((_, e)) = TEXTS.iter().find(|(i, _)| *i == text) {
        return e.to_string();
    }
    // testi con parti variabili: "Porta {} aperta…" ecc.
    for (it, en) in TEXTS.iter().filter(|(i, _)| i.contains("{}")) {
        if let Some(parts) = matches(it, text) {
            let args: Vec<&dyn std::fmt::Display> =
                parts.iter().map(|p| p as &dyn std::fmt::Display).collect();
            return fill_en(en, &args);
        }
    }
    for (it, en) in PREFIXES {
        if let Some(rest) = text.strip_prefix(it) {
            return format!("{en}{}", dynamic(rest));
        }
    }
    text.to_string()
}

/// Confronta il testo con un modello "{}" e restituisce le parti variabili.
fn matches(template: &str, text: &str) -> Option<Vec<String>> {
    let pieces: Vec<&str> = template.split("{}").collect();
    let mut rest = text.strip_prefix(pieces[0])?;
    let mut parts = Vec::new();
    for (n, piece) in pieces.iter().enumerate().skip(1) {
        let last = n == pieces.len() - 1;
        let at = if piece.is_empty() {
            if last {
                rest.len()
            } else {
                return None;
            }
        } else if last {
            rest.strip_suffix(piece).map(|r| r.len())?
        } else {
            rest.find(piece)?
        };
        parts.push(rest[..at].to_string());
        rest = &rest[at + piece.len()..];
    }
    rest.is_empty().then_some(parts)
}

/// Come fill ma con un modello già tradotto.
fn fill_en(template: &str, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::new();
    let mut rest = template;
    for arg in args {
        let Some(i) = rest.find("{}") else { break };
        out.push_str(&rest[..i]);
        out.push_str(&arg.to_string());
        rest = &rest[i + 2..];
    }
    out.push_str(rest);
    out
}

const PREFIXES: &[(&str, &str)] = &[
    ("Rete P2P non disponibile: ", "P2P network not available: "),
    ("Servizio non modificato: ", "Service not changed: "),
    ("Download fallito: ", "Download failed: "),
    ("Invio fallito: ", "Upload failed: "),
    ("File ricevuto: ", "File received: "),
    ("Scaricato in ", "Downloaded to "),
    ("Impossibile salvare il file: ", "Cannot save the file: "),
    ("Impossibile salvare ", "Cannot save "),
    ("Inviato: ", "Sent: "),
    ("Inviata la cartella ", "Folder sent: "),
    ("Cartella ", "Folder "),
    ("Invio ", "Sending "),
    ("Download ", "Downloading "),
    ("Aggiornamento non riuscito: ", "Update failed: "),
    ("Relay non raggiungibile: ", "Relay unreachable: "),
    ("Porta ", "Port "),
    ("download fallito ", "download failed "),
];

const TEXTS: &[(&str, &str)] = &[
    // pagina iniziale
    ("Controlla un PC", "Control a computer"),
    ("ID o indirizzo IP", "ID or IP address"),
    ("123 456 789 oppure 192.168.1.20", "123 456 789 or 192.168.1.20"),
    ("Password", "Password"),
    ("Connetti", "Connect"),
    ("Connessione in corso", "Connecting"),
    ("Ricorda la password (salvata cifrata)", "Remember the password (stored encrypted)"),
    ("Per usare l'ID imposta un relay nelle Impostazioni", "To use an ID, set a relay in Settings"),
    ("Recenti", "Recent"),
    ("I PC a cui ti colleghi compaiono qui.", "Computers you connect to appear here."),
    ("Nome del PC", "Computer name"),
    ("Salva nome", "Save name"),
    ("Togli dai recenti", "Remove from recent"),
    ("Rinomina", "Rename"),
    ("Dimentica password", "Forget password"),
    ("password salvata", "password saved"),
    ("ID di questo PC", "This computer's ID"),
    ("Copia ID", "Copy ID"),
    ("Password temporanea", "One-time password"),
    ("Copia password", "Copy password"),
    ("Genera una nuova password", "Generate a new password"),
    ("Cambia dopo ogni sessione.", "Changes after every session."),
    ("Impostazioni", "Settings"),
    ("adesso", "just now"),
    ("{} min fa", "{} min ago"),
    ("{} h fa", "{} h ago"),
    ("ieri", "yesterday"),
    ("{} giorni fa", "{} days ago"),
    // stato
    ("Online sul relay", "Online on the relay"),
    ("Relay non configurato", "No relay set"),
    ("Connessioni dirette disattivate", "Direct connections off"),
    ("Porta {} aperta per la rete locale", "Port {} open for the local network"),
    ("Porta {} non disponibile", "Port {} not available"),
    // impostazioni
    ("Indietro", "Back"),
    ("Connessione", "Connection"),
    ("Server relay, per collegarsi da internet con l'ID", "Relay server, to connect by ID over the internet"),
    (
        "Password fissa, per entrare quando non c'è nessuno (almeno 8 caratteri)",
        "Fixed password, to connect when nobody is there (at least 8 characters)",
    ),
    ("Disattivata", "Off"),
    ("Salva", "Save"),
    ("Salvato", "Saved"),
    ("La password fissa deve avere almeno 8 caratteri", "The fixed password needs at least 8 characters"),
    ("Connessioni dirette", "Direct connections"),
    (
        "Permette di entrare con l'indirizzo IP di questo PC",
        "Allows connecting with this computer's IP address",
    ),
    ("Chiedi conferma prima di ogni accesso", "Ask before every connection"),
    (
        "Con la password temporanea decidi tu chi entra. Con quella fissa si entra subito",
        "With the one-time password you decide who gets in. The fixed password connects right away",
    ),
    ("Cosa può fare chi si collega", "What the other person can do"),
    ("Usare mouse e tastiera", "Use mouse and keyboard"),
    ("Se spento può solo guardare lo schermo", "When off, they can only watch the screen"),
    ("Condividere gli appunti", "Share the clipboard"),
    ("Il testo copiato passa da un PC all'altro", "Copied text moves between the computers"),
    ("Trasferire file", "Transfer files"),
    ("Può inviare file e scaricarli da questo PC", "Can send files and download them from this computer"),
    ("Sistema", "System"),
    ("Resta attivo nell'area di notifica", "Keep running in the notification area"),
    (
        "Chiudendo la finestra AstroDesk continua a ricevere connessioni",
        "Closing the window keeps AstroDesk available for connections",
    ),
    ("Avvia con Windows", "Start with the system"),
    ("Si apre quando accedi al tuo utente", "Opens when you sign in"),
    ("Impossibile modificare l'avvio automatico", "Cannot change automatic start"),
    ("Lingua", "Language"),
    ("Audio", "Audio"),
    ("Ascolta l'audio del PC remoto", "Listen to the remote computer's audio"),
    ("Audio non disponibile sul PC remoto", "Audio is not available on the remote computer"),
    ("Gestito dal servizio di AstroDesk", "Handled by the AstroDesk service"),
    ("Online tramite il servizio", "Online through the service"),
    ("Collegamento diretto P2P", "Direct P2P connection"),
    (
        "Salta il relay per andare più veloce, ma l'altro PC vede il tuo IP pubblico",
        "Skips the relay for more speed, but the other computer sees your public IP",
    ),
    ("Servizio per l'accesso non presidiato", "Service for unattended access"),
    (
        "Schermata di blocco, UAC e accesso prima del login (chiede l'amministratore)",
        "Lock screen, UAC and access before login (asks for administrator)",
    ),
    ("Installazione del servizio…", "Installing the service…"),
    ("Servizio installato", "Service installed"),
    ("Servizio rimosso", "Service removed"),
    ("Ctrl+Alt+Canc", "Ctrl+Alt+Del"),
    ("Automatica", "Automatic"),
    // sessione
    ("Disconnetti", "Disconnect"),
    ("Solo visione", "View only"),
    ("Mouse da gioco", "Game mouse"),
    ("Mouse catturato: Ctrl+Alt+Maiusc+M per liberarlo", "Mouse captured: Ctrl+Alt+Shift+M to release it"),
    (
        "Cattura il puntatore e manda movimenti relativi, come vogliono i giochi in prima persona. Ctrl+Alt+Maiusc+M lo cattura o lo libera.",
        "Captures the pointer and sends relative movement, as first-person games expect. Ctrl+Alt+Shift+M captures or releases it.",
    ),
    ("Schermo {}", "Screen {}"),
    ("Schermo {} ({} x {})", "Screen {} ({} x {})"),
    ("Qualità: {}", "Quality: {}"),
    ("Veloce", "Fast"),
    ("Bilanciata", "Balanced"),
    ("Nitida", "Sharp"),
    ("Comandi", "Actions"),
    ("Serve il servizio di AstroDesk sul PC remoto", "Needs the AstroDesk service on the remote computer"),
    ("Gestione attività", "Task Manager"),
    ("Mostra desktop", "Show desktop"),
    ("Esegui", "Run"),
    ("Esplora file", "File Explorer"),
    ("Chiudi finestra attiva", "Close active window"),
    ("Chat", "Chat"),
    ("Chat ({})", "Chat ({})"),
    ("File", "Files"),
    ("Schermo intero", "Full screen"),
    ("Esci da schermo intero", "Exit full screen"),
    ("File remoti", "Remote files"),
    ("Dischi", "Drives"),
    ("Chiudi", "Close"),
    ("Aggiorna elenco", "Refresh"),
    ("Cartella superiore", "Parent folder"),
    ("Scarica la cartella", "Download folder"),
    (
        "Clicca un file per scaricarlo, trascinane uno sulla finestra per inviarlo.",
        "Click a file to download it, drop one on the window to send it.",
    ),
    ("Rilascia per inviare al PC remoto", "Drop to send to the remote computer"),
    (
        "In attesa che l'utente del PC remoto accetti la connessione…",
        "Waiting for the remote user to accept…",
    ),
    ("Sessione terminata", "Session ended"),
    ("Connessione chiusa", "Connection closed"),
    ("Dati video non validi", "Invalid video data"),
    ("Scrivi un messaggio", "Type a message"),
    ("Invia", "Send"),
    ("Nessun messaggio.", "No messages."),
    // PC controllato
    ("Questo PC è controllato", "This computer is being controlled"),
    ("da {}, {}", "by {}, {}"),
    ("Richiesta di accesso", "Connection request"),
    (
        "Qualcuno ({}) vuole vedere e controllare questo PC.",
        "Someone ({}) wants to see and control this computer.",
    ),
    (
        "Accetta solo se conosci questa persona e te l'aspettavi.",
        "Accept only if you know this person and expected it.",
    ),
    ("Accetta", "Accept"),
    ("Rifiuta", "Decline"),
    // aggiornamenti
    (
        "AstroDesk {} è disponibile (hai la {}). Vuoi aggiornare?",
        "AstroDesk {} is available (you have {}). Update now?",
    ),
    ("Aggiorna", "Update"),
    ("No", "No"),
    ("Spunta se non vuoi vedere più questo banner", "Tick to stop showing this banner"),
    ("Download di AstroDesk {} in corso…", "Downloading AstroDesk {}…"),
    ("Scarica dal sito", "Download from the website"),
    // area di notifica
    ("Apri AstroDesk", "Open AstroDesk"),
    ("Esci", "Quit"),
    // messaggi dal PC remoto e dalla rete
    ("Password errata", "Wrong password"),
    ("Troppi tentativi errati: riprova tra un minuto", "Too many wrong attempts: try again in a minute"),
    ("Il PC remoto è già in una sessione", "The remote computer is already in a session"),
    (
        "Versione diversa di AstroDesk: aggiorna entrambi i PC",
        "Different AstroDesk versions: update both computers",
    ),
    ("L'host non conosce la password", "The remote computer does not know the password"),
    ("Per usare l'ID configura prima il relay", "Set a relay first to use an ID"),
    ("PC non raggiungibile (spento, offline o ID errato)", "Computer unreachable (off, offline or wrong ID)"),
    ("L'utente del PC remoto ha rifiutato la connessione", "The remote user declined the connection"),
    ("Il PC remoto non permette i file", "The remote computer does not allow files"),
    ("Aspetta la fine del download in corso", "Wait for the current download to finish"),
    ("Schermo protetto (UAC o blocco): non visibile", "Protected screen (UAC or lock screen): not visible"),
    (
        "Schermo non visibile: concedi a AstroDesk il permesso Registrazione schermo",
        "Screen not visible: give AstroDesk the Screen Recording permission",
    ),
    ("sessione chiusa", "session closed"),
    ("il file scaricato non corrisponde al checksum", "the downloaded file does not match the checksum"),
    ("si possono inviare solo file, non cartelle", "only files can be sent"),
    // rete P2P senza relay e codici di invito
    ("Codice di invito", "Invite code"),
    (
        "Per chi non riesce a collegarsi con l'ID. Mandalo insieme alla password.",
        "For someone who can't connect with the ID. Send it together with the password.",
    ),
    ("Copia codice", "Copy code"),
    ("Codice di risposta (se te lo mandano)", "Reply code (if you receive one)"),
    ("Usa", "Use"),
    ("Apertura verso l'altro PC per 30 secondi", "Opening towards the other computer for 30 seconds"),
    ("Codice di risposta non valido", "Invalid reply code"),
    ("Collegamento P2P non attivo", "P2P connection not active"),
    ("ID, indirizzo IP o codice di invito", "ID, IP address or invite code"),
    (
        "Se non si collega entro pochi secondi, manda questo codice di risposta all'altro PC: va incollato sotto il suo codice di invito.",
        "If it doesn't connect within a few seconds, send this reply code to the other computer: it goes under its invite code.",
    ),
    (
        "Server relay (facoltativo): se impostato si prova prima della rete P2P",
        "Relay server (optional): if set, it is tried before the P2P network",
    ),
    (
        "Serve per usare l'ID senza relay. L'altro PC vede il tuo IP pubblico",
        "Needed to use the ID without a relay. The other computer sees your public IP",
    ),
    ("Ricerca della rete P2P", "Looking for the P2P network"),
    ("Online con l'ID (rete P2P)", "Online with the ID (P2P network)"),
    ("Rete P2P non raggiungibile, nuovo tentativo a breve", "P2P network unreachable, retrying soon"),
    ("Annuncio sulla rete P2P non riuscito, nuovo tentativo", "Announcement on the P2P network failed, retrying"),
    (
        "Collegamento P2P disattivato: l'ID funziona solo con un relay",
        "P2P connection off: the ID only works with a relay",
    ),
    ("Codice di invito non valido: copialo di nuovo per intero", "Invalid invite code: copy it again in full"),
    (
        "Nessuna risposta dall'altro PC: manda il codice di risposta e assicurati che lo incolli",
        "No answer from the other computer: send the reply code and make sure they paste it",
    ),
    (
        "PC trovato, ma le due reti bloccano il collegamento diretto: prova con un codice di invito o un relay",
        "Computer found, but the two networks block a direct connection: try an invite code or a relay",
    ),
    (
        "PC non raggiungibile (spento, offline, ID errato o P2P disattivato)",
        "Computer unreachable (off, offline, wrong ID or P2P disabled)",
    ),
    ("ID non valido", "Invalid ID"),
    ("Annulla", "Cancel"),    // accesso sempre attivo
    ("Accetta sempre", "Always allow"),
    (
        "Questo dispositivo potrà ricollegarsi quando vuole senza conferma. AstroDesk partirà con il sistema e resterà attivo in background. Puoi revocarlo dalle impostazioni.",
        "This device will be able to reconnect at any time without asking. AstroDesk will start with the system and keep running in the background. You can revoke it in the settings.",
    ),
    ("Accesso sempre attivo", "Always-on access"),
    ("accesso sempre attivo", "always-on access"),
    ("Consenti sempre", "Always allow"),
    ("Potrà ricollegarsi quando vuole senza conferma", "It will be able to reconnect at any time without asking"),
    (
        "Accesso sempre attivo: potrai ricollegarti a questo PC senza conferma",
        "Always-on access: you can reconnect to this computer without asking",
    ),
    (
        "Questo PC ha revocato l'accesso sempre attivo: inserisci la password",
        "This computer revoked the always-on access: enter the password",
    ),
    ("Aggiorna AstroDesk per usare l'accesso sempre attivo", "Update AstroDesk to use always-on access"),
    ("Dimentica accesso", "Forget access"),
    (
        "Nessun dispositivo. Quando qualcuno chiede di collegarsi scegli «Accetta sempre»: potrà tornare quando vuole senza conferma.",
        "No devices. When someone asks to connect, choose “Always allow”: they can come back at any time without asking.",
    ),
    ("aggiunto {}", "added {}"),
    ("ultimo accesso {}", "last access {}"),
    ("Dispositivo senza nome", "Unnamed device"),
    ("Revoca", "Revoke"),
    ("Dovrà di nuovo inserire la password", "It will have to enter the password again"),
    (
        "AstroDesk parte con il sistema e chiudendo la finestra resta attivo in background: questi dispositivi possono collegarsi in qualunque momento.",
        "AstroDesk starts with the system and keeps running in the background when you close the window: these devices can connect at any time.",
    ),
    ("Con AstroDesk chiuso questi dispositivi non possono collegarsi.", "While AstroDesk is closed these devices cannot connect."),
    ("Resta sempre attivo", "Keep running"),
    (
        "Per collegarti anche prima dell'accesso a Windows attiva il servizio qui sotto.",
        "To connect even before signing in to Windows, turn on the service below.",
    ),
    // ricerca dei file remoti
    ("Cerca nei dischi", "Search the drives"),
    ("Cerca in questa cartella", "Search this folder"),
    ("Cerca anche nelle sottocartelle", "Search subfolders too"),
    (
        "Invio: cerca anche in tutte le sottocartelle. * e ? come in Esplora file.",
        "Enter: search all subfolders too. * and ? work as in File Explorer.",
    ),
    (
        "Il PC remoto ha una versione che cerca solo nella cartella aperta.",
        "The remote computer runs a version that only searches the open folder.",
    ),
    ("Nessun elemento con questo nome in questa cartella.", "Nothing with this name in this folder."),
    ("Ricerca in corso: {}", "Searching: {}"),
    ("Cerca in tutti i dischi", "Search all drives"),
    ("schermo fermo", "screen idle"),
    ("Nessun risultato", "No results"),
    ("Primi {} risultati", "First {} results"),
    ("1 risultato", "1 result"),
    ("{} risultati", "{} results"),
    ("Chiudi i risultati", "Close results"),
    ("Ferma la ricerca", "Stop searching"),
    ("tutti i dischi", "all drives"),
    ("«{}» in {}", "“{}” in {}"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traduzioni() {
        set("en");
        assert_eq!(t("Connetti"), "Connect");
        assert_eq!(fill("Schermo {} ({} x {})", &[&1, &1920, &1080]), "Screen 1 (1920 x 1080)");
        assert_eq!(dynamic("Download fallito: Password errata"), "Download failed: Wrong password");
        assert_eq!(dynamic("testo sconosciuto"), "testo sconosciuto");
        set("it");
        assert_eq!(t("Connetti"), "Connetti");
        assert_eq!(fill("Schermo {}", &[&2]), "Schermo 2");
        set("en");
        assert_eq!(dynamic("Porta 21118 aperta per la rete locale"), "Port 21118 open for the local network");
        assert_eq!(dynamic("File ricevuto: a.txt"), "File received: a.txt");
        set("it");
        // nessuna voce doppia
        for (i, (a, _)) in TEXTS.iter().enumerate() {
            assert!(!TEXTS[i + 1..].iter().any(|(b, _)| a == b), "{a}");
        }
    }
}
