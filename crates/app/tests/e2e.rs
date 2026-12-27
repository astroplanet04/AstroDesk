//! Prova completa: relay + host + viewer veri, sullo schermo di questo PC.
//! Mouse e appunti si provano solo in CI, per non disturbare chi sta usando il PC.

use astro_protocol::Msg;
use astrodesk::config::Config;
use astrodesk::host::Host;
use astrodesk::transfer::create_download;
use astrodesk::viewer::{Event, Session};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

fn wait<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "tempo scaduto: {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Ritorna (larghezza, altezza, pixel coperti) del primo fotogramma.
fn first_frame(s: &Session) -> (usize, usize, usize) {
    wait("fotogramma", || {
        s.events.lock().unwrap().drain(..).find_map(|e| match e {
            Event::Frame(f) => {
                let area = f.patches.iter().map(|p| p.image.size[0] * p.image.size[1]).sum();
                Some((f.width, f.height, area))
            }
            _ => None,
        })
    })
}

fn connect(target: &str, password: &str, relay: &str) -> std::io::Result<Session> {
    Session::connect(target, password, relay, received_dir(), || {})
}

/// Dove il viewer salva i file scaricati.
fn received_dir() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("astrodesk-ricevuti-{}", std::process::id()))
}

/// Aspetta l'evento cercato (i fotogrammi li conferma già il viewer appena decodificati).
fn event<T>(s: &Session, what: &str, mut pick: impl FnMut(Event) -> Option<T>) -> T {
    wait(what, || {
        let list: Vec<Event> = s.events.lock().unwrap().drain(..).collect();
        list.into_iter().find_map(&mut pick)
    })
}

fn notice(s: &Session) -> String {
    event(s, "avviso", |e| if let Event::Notice(t) = e { Some(t) } else { None })
}

fn failure(r: std::io::Result<Session>) -> String {
    match r {
        Ok(_) => panic!("doveva fallire"),
        Err(e) => e.to_string(),
    }
}

fn start() -> (Arc<Host>, String, String, std::path::PathBuf) {
    astrodesk::capture::dpi_aware();
    let relay = TcpListener::bind("127.0.0.1:0").unwrap();
    let relay_addr = relay.local_addr().unwrap().to_string();
    thread::spawn(move || astro_relay::serve(relay, None));

    let dir = std::env::temp_dir().join(format!("astrodesk-test-{}", astrodesk::config::new_id()));
    let config = Config {
        relay: relay_addr.clone(),
        fixed_password: "password-fissa".into(),
        ask_approval: false,
        ..Config::default()
    };
    let host = Host::new(config, dir.clone(), Box::new(|| {}));

    let direct = TcpListener::bind("127.0.0.1:0").unwrap();
    let direct_addr = direct.local_addr().unwrap().to_string();
    let h = host.clone();
    thread::spawn(move || h.serve_direct(direct));
    let h = host.clone();
    thread::spawn(move || h.relay_loop());
    wait("registrazione", || (*host.relay_status.lock().unwrap() == "Online sul relay").then_some(()));
    (host, relay_addr, direct_addr, dir)
}

#[cfg(windows)]
fn f24() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_F24};
    unsafe { GetAsyncKeyState(VK_F24 as i32) as u16 & 0x8000 != 0 }
}

#[cfg(windows)]
fn cursor() -> (i32, i32) {
    let mut p = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p) };
    (p.x, p.y)
}

#[cfg(not(windows))]
fn cursor() -> (i32, i32) {
    use enigo::Mouse;
    enigo::Enigo::new(&enigo::Settings::default()).unwrap().location().unwrap()
}

fn mouse_and_clipboard(s: &Session, w: i32, h: i32) {
    s.send(Msg::MouseMove { x: 32768, y: 32768 });
    wait("mouse al centro", || {
        let (x, y) = cursor();
        ((x - w / 2).abs() <= 2 && (y - h / 2).abs() <= 2).then_some(())
    });
    // Movimento relativo (mouse da gioco): l'accelerazione di Windows può cambiare i pixel esatti
    s.send(Msg::MouseRelative { dx: 40, dy: 30 });
    wait("mouse spostato", || {
        let (x, y) = cursor();
        (x > w / 2 + 5 && y > h / 2 + 5).then_some(())
    });
    // Attraverso il blocco comune: l'host legge gli appunti nello stesso processo
    s.send(Msg::Clipboard("appunti àè€".into()));
    wait("appunti", || astrodesk::clipboard::get().is_some_and(|t| t == "appunti àè€").then_some(()));
}

#[test]
fn sessione_tramite_relay_e_diretta() {
    #[cfg(windows)]
    if std::env::var_os("CI").is_some() {
        // Registra lo stack anche per le eccezioni native del processo di test.
        unsafe extern "system" fn crash(_: *mut std::ffi::c_void) -> i32 {
            eprintln!("Stack nativo: {}", std::backtrace::Backtrace::force_capture());
            0
        }
        unsafe extern "system" {
            fn SetUnhandledExceptionFilter(
                filter: unsafe extern "system" fn(*mut std::ffi::c_void) -> i32,
            ) -> usize;
        }
        unsafe { SetUnhandledExceptionFilter(crash) };
    }
    let (host, relay, direct, dir) = start();
    let id = host.config.lock().unwrap().id.clone();
    let password = host.temp_password.lock().unwrap().clone();

    assert!(failure(connect(&id, "sbagliata", &relay)).contains("Password errata"));
    assert!(failure(connect("111111111", &password, &relay)).contains("non raggiungibile"));

    // Relay + password temporanea
    let s = connect(&id, &password, &relay).unwrap();
    let (w, h, area) = first_frame(&s);
    assert_eq!(area, w * h, "il primo fotogramma deve coprire tutto lo schermo");
    println!("schermo {w}x{h}, via {}", s.link);
    assert!(host.active_session().is_some());
    // Sulla stessa macchina la via diretta si apre sempre
    assert_eq!(s.link, "P2P");
    assert_eq!(host.active_session().unwrap().0, "p2p");

    // Un secondo viewer viene rifiutato
    assert!(failure(connect(&direct, &password, &relay)).contains("già in una sessione"));

    #[cfg(windows)]
    {
        s.send(Msg::Key { scan: 0x76, extended: false, down: true });
        wait("tasto premuto", || f24().then_some(()));
        s.send(Msg::ReleaseAll);
        wait("tasto rilasciato", || (!f24()).then_some(()));
    }

    if std::env::var_os("CI").is_some() {
        // Le dimensioni dello schermo, non del video: con poca banda il video può essere ridotto
        let screen = astrodesk::capture::monitors()[0];
        mouse_and_clipboard(&s, screen.w, screen.h);
    }
    wait("latenza", || (s.stats.lock().unwrap().ping_ms < 5000).then_some(()));

    // Trasferimento file (più blocchi), con nome che tenta di uscire dalla cartella
    let source = dir.join("sorgente");
    std::fs::create_dir_all(&source).unwrap();
    let data: Vec<u8> = (0..1_000_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(source.join("prova.bin"), &data).unwrap();
    s.send_file(source.join("prova.bin"));
    let text = notice(&s);
    assert!(text.starts_with("File ricevuto"), "{text}");
    assert_eq!(std::fs::read(dir.join("prova.bin")).unwrap(), data);

    // Elenco remoto e download, anche di un file vuoto
    let folder = source.to_string_lossy().into_owned();
    std::fs::write(source.join("vuoto.txt"), "").unwrap();
    s.send(Msg::ListDir(folder.clone()));
    let list = event(&s, "elenco", |e| if let Event::Dir(_, l) = e { Some(l.unwrap()) } else { None });
    assert_eq!(
        list.iter().map(|e| (e.name.as_str(), e.size)).collect::<Vec<_>>(),
        [("prova.bin", 1_000_000), ("vuoto.txt", 0)]
    );
    s.send(Msg::ListDir(String::new()));
    let disks = event(&s, "dischi", |e| if let Event::Dir(_, l) = e { Some(l.unwrap()) } else { None });
    assert!(disks.iter().any(|d| d.name == if cfg!(windows) { "C:\\" } else { "/" }));
    for (name, content) in [("prova.bin", data.as_slice()), ("vuoto.txt", b"")] {
        s.send(Msg::GetFile(source.join(name).to_string_lossy().into_owned()));
        let text = notice(&s);
        assert!(text.starts_with("Scaricato"), "{text}");
        assert_eq!(std::fs::read(received_dir().join(name)).unwrap(), content);
        thread::sleep(Duration::from_millis(50));
    }
    s.send(Msg::GetFile(source.join("non-esiste").to_string_lossy().into_owned()));
    assert!(notice(&s).starts_with("Download fallito"));

    // Chat nei due sensi
    s.send(Msg::Chat("ciao dal viewer".into()));
    wait("chat all'host", || {
        host.chat.lock().unwrap().iter().any(|m| !m.0 && m.1 == "ciao dal viewer").then_some(())
    });
    host.send_chat("ciao dall'host");
    let got = event(&s, "chat al viewer", |e| if let Event::Chat(t) = e { Some(t) } else { None });
    assert_eq!(got, "ciao dall'host");
    let hello = host.remote.lock().unwrap().clone().expect("hello del viewer");
    assert_eq!(hello.version, env!("CARGO_PKG_VERSION"));

    // Cartelle nei due sensi, con sottocartelle
    let tree = source.join("Albero");
    std::fs::create_dir_all(tree.join("sotto/profondo")).unwrap();
    std::fs::write(tree.join("a.txt"), "uno").unwrap();
    std::fs::write(tree.join("sotto/profondo/b.bin"), vec![7u8; 300_000]).unwrap();
    s.send_file(tree.clone());
    wait("cartella caricata", || {
        std::fs::read(dir.join("Albero/sotto/profondo/b.bin")).ok().filter(|d| d.len() == 300_000).map(|_| ())
    });
    assert_eq!(std::fs::read_to_string(dir.join("Albero/a.txt")).unwrap(), "uno");
    s.send(Msg::GetFolder(tree.to_string_lossy().into_owned()));
    let text = notice(&s);
    assert!(text.contains("2 file"), "{text}");
    assert_eq!(std::fs::read(received_dir().join("Albero/sotto/profondo/b.bin")).unwrap().len(), 300_000);

    // Permessi tolti a sessione aperta: niente tasti né file
    {
        let mut c = host.config.lock().unwrap();
        c.allow_input = false;
        c.allow_files = false;
    }
    s.send(Msg::Key { scan: 0x76, extended: false, down: true });
    event(&s, "permessi", |e| matches!(e, Event::Permissions { input: false, files: false }).then_some(()));
    thread::sleep(Duration::from_millis(200));
    #[cfg(windows)]
    #[cfg(windows)]
    assert!(!f24(), "il tasto doveva essere ignorato");
    s.send(Msg::GetFile(source.join("prova.bin").to_string_lossy().into_owned()));
    assert!(notice(&s).contains("non permette"));
    s.send(Msg::ListDir(String::new()));
    assert!(event(&s, "elenco negato", |e| if let Event::Dir(_, l) = e { Some(l.is_err()) } else { None }));

    // Chiusura: l'host torna libero e cambia password
    drop(s);
    wait("fine sessione", || host.active_session().is_none().then_some(()));
    wait("nuova password", || (*host.temp_password.lock().unwrap() != password).then_some(()));
    assert!(failure(connect(&id, &password, &relay)).contains("Password errata"));

    // Diretta + password fissa, poi disconnessione voluta dall'host
    let s = connect(&direct, "password-fissa", "").unwrap();
    first_frame(&s);
    host.kick();
    wait("chiusura", || s.events.lock().unwrap().iter().any(|e| matches!(e, Event::Closed(_))).then_some(()));
    wait("host libero", || host.active_session().is_none().then_some(()));

    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(received_dir());
}

#[test]
fn conferma_di_accesso() {
    let (host, relay, direct, dir) = start();
    host.config.lock().unwrap().ask_approval = true;
    let password = host.temp_password.lock().unwrap().clone();

    // Rifiutata
    let s = connect(&direct, &password, &relay).unwrap();
    event(&s, "attesa", |e| matches!(e, Event::Waiting).then_some(()));
    wait("richiesta", || host.pending_approval());
    host.decide(false);
    assert!(notice(&s).contains("rifiutato"));
    wait("host libero", || host.active_session().is_none().then_some(()));

    // Accettata: poi arrivano i fotogrammi
    let password = host.temp_password.lock().unwrap().clone();
    let s = connect(&direct, &password, &relay).unwrap();
    wait("richiesta", || host.pending_approval());
    host.decide(true);
    event(&s, "accettata", |e| matches!(e, Event::Accepted).then_some(()));
    first_frame(&s);
    drop(s);
    wait("fine", || host.active_session().is_none().then_some(()));

    // La password fissa non chiede conferma
    let s = connect(&direct, "password-fissa", &relay).unwrap();
    first_frame(&s);
    assert!(host.pending_approval().is_none());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn blocco_dopo_cinque_errori() {
    let (_host, relay, direct, dir) = start();
    for _ in 0..5 {
        assert!(failure(connect(&direct, "no", &relay)).contains("Password errata"));
    }
    assert!(failure(connect(&direct, "password-fissa", &relay)).contains("Troppi tentativi"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn nomi_dei_file_resi_sicuri() {
    let dir = std::env::temp_dir().join(format!("astrodesk-nomi-{}", astrodesk::config::new_id()));
    for name in ["..\\..\\evil.exe", "../../evil.exe", "C:\\Windows\\evil.exe", "CON.txt", "..", "a:b.txt"] {
        let (_, path) = create_download(&dir, name).unwrap();
        assert_eq!(path.parent().unwrap(), dir, "{name}");
    }
    assert!(dir.join("evil (2).exe").exists());
    let _ = std::fs::remove_dir_all(dir);
}

/// Senza relay: l'host si fa trovare in rete locale (broadcast sulla porta fissa) e con il codice
/// di invito. Stesso PC, quindi niente DHT: quella si prova a parte, con internet.
#[test]
fn id_e_invito_senza_relay() {
    astrodesk::capture::dpi_aware();
    let dir = std::env::temp_dir().join(format!("astrodesk-test-{}", astrodesk::config::new_id()));
    let config = Config {
        relay: String::new(),
        ask_approval: false,
        // la porta TCP fissa potrebbe essere di un AstroDesk acceso: qui serve solo quella UDP
        direct: false,
        direct_port: astro_protocol::DIRECT_PORT,
        p2p: true,
        ..Config::default()
    };
    let id = config.id.clone();
    let host = Host::new(config, dir.clone(), Box::new(|| {}));
    host.start();
    let invite =
        wait("codice di invito", || Some(host.invite.lock().unwrap().clone()).filter(|c| !c.is_empty()));
    assert!(astrodesk::wan::parse_invite(&invite).is_some_and(|i| i.id == id));

    // Con l'ID: il viewer trova l'host in broadcast
    let password = host.temp_password.lock().unwrap().clone();
    let s = connect(&id, &password, "").expect("connessione con l'ID senza relay");
    assert_eq!(s.link, "P2P");
    let (w, h, area) = first_frame(&s);
    assert!(w > 0 && h > 0 && area > 0);
    drop(s);
    wait("fine sessione", || host.active_session().is_none().then_some(()));

    // Con il codice di invito; la password è cambiata dopo la sessione
    let password = wait("nuova password", || {
        Some(host.temp_password.lock().unwrap().clone()).filter(|p| *p != password)
    });
    let s = connect(&invite, &password, "").expect("connessione con il codice di invito");
    assert_eq!(s.link, "P2P");
    first_frame(&s);
    drop(s);
    wait("fine sessione", || host.active_session().is_none().then_some(()));

    // Password sbagliata: QUIC si apre ma SPAKE2 respinge
    assert!(failure(connect(&id, "sbagliata", "")).contains("Password errata"));
    // Codice rovinato
    let broken = format!("{}X", &invite[..invite.len() - 2]);
    assert!(connect(&broken, &password, "").is_err());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn accesso_sempre_attivo_e_ricerca() {
    // La configurazione si salva: mai in quella vera di chi lancia i test
    let data = std::env::temp_dir().join(format!("astrodesk-dati-{}", astrodesk::config::new_id()));
    std::env::set_var("ASTRODESK_DATA", &data);
    let (host, relay, direct, dir) = start();
    host.config.lock().unwrap().ask_approval = true;

    // "Accetta sempre": il viewer riceve la chiave
    let password = host.temp_password.lock().unwrap().clone();
    let s = connect(&direct, &password, &relay).unwrap();
    wait("richiesta", || host.pending_approval());
    host.allow_always();
    // `event` scarta gli altri eventi già arrivati: accettazione e chiave si guardano insieme
    let (mut accepted, mut token) = (false, None);
    event(&s, "accettata e chiave", |e| {
        match e {
            Event::Accepted => accepted = true,
            Event::Trusted(t) => token = Some(t),
            _ => {}
        }
        (accepted && token.is_some()).then_some(())
    });
    let token = token.unwrap();
    assert!(token.starts_with(astro_protocol::TRUST_PREFIX));
    assert_eq!(host.config.lock().unwrap().trusted.len(), 1);
    // nel file c'è solo la versione cifrata
    let saved = std::fs::read_to_string(data.join("config.json")).unwrap();
    assert!(!saved.contains(token.rsplit(':').next().unwrap()));

    // Ricerca nelle sottocartelle del PC remoto
    let root = dir.join("cerca");
    std::fs::create_dir_all(root.join("a").join("b")).unwrap();
    std::fs::write(root.join("a").join("b").join("Preventivo 2026.pdf"), b"pdf").unwrap();
    std::fs::write(root.join("preventivo.txt"), b"").unwrap();
    s.send(Msg::Search { id: 7, root: root.to_string_lossy().into(), query: "preventivo *.pdf".into() });
    let mut hits = Vec::new();
    event(&s, "risultati", |e| match e {
        Event::Found(7, h, done) => {
            hits.extend(h);
            done.then_some(())
        }
        _ => None,
    });
    assert_eq!(hits.len(), 1);
    assert!(hits[0].path.ends_with("Preventivo 2026.pdf") && hits[0].size == 3);
    drop(s);
    wait("fine", || host.active_session().is_none().then_some(()));

    // Con la chiave si rientra senza conferma, anche dopo il cambio della password temporanea
    let s = connect(&direct, &token, &relay).unwrap();
    first_frame(&s);
    assert!(host.pending_approval().is_none());
    assert!(host.trusted_session.lock().unwrap().is_some());
    assert!(host.config.lock().unwrap().trusted[0].last > 0);

    // Revocata a sessione aperta: la sessione si chiude e la chiave non vale più
    let id = host.config.lock().unwrap().trusted[0].id.clone();
    host.revoke(&id);
    event(&s, "chiusura", |e| matches!(e, Event::Closed(_)).then_some(()));
    wait("fine", || host.active_session().is_none().then_some(()));
    assert_eq!(failure(connect(&direct, &token, &relay)), "Password errata");
    assert!(host.config.lock().unwrap().trusted.is_empty());
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(data);
}
