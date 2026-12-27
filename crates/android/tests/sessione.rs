//! L'app intera, senza finestra, contro un finto PC: gesti e testo devono arrivare in rete.
#![cfg(not(target_os = "android"))]

use astro_protocol::*;
use astrodesk_android::app::App;
use astrodesk_android::sistema::{arrivato, Ingresso};
use eframe::egui::{self, pos2, Pos2, TouchPhase};
use std::net::TcpListener;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

const LATO: [u32; 2] = [320, 160];

fn finto_pc(ascolto: TcpListener) -> Receiver<Msg> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let (flusso, _) = ascolto.accept().unwrap();
        let (mut fuori, mut dentro, _) = handshake_host(flusso, &["segreta".into()]).unwrap();
        let hello = Hello { os: "windows".into(), ..Default::default() };
        fuori.send(&Msg::Hello(hello)).unwrap();
        fuori.send(&Msg::Permissions { input: true, clipboard: true, files: true }).unwrap();
        let [w, h] = LATO;
        let mut jpeg = Vec::new();
        jpeg_encoder::Encoder::new(&mut jpeg, 80)
            .encode(&vec![90; (w * h * 3) as usize], w as u16, h as u16, jpeg_encoder::ColorType::Rgb)
            .unwrap();
        let tiles = vec![Tile { x: 0, y: 0, w, h, jpeg }];
        fuori.send(&Msg::Frame { width: w, height: h, tiles }).unwrap();
        while let Ok(m) = dentro.recv() {
            if tx.send(m).is_err() {
                break;
            }
        }
    });
    rx
}

struct Telefono {
    ctx: egui::Context,
    app: App,
    ora: f64,
}

impl Telefono {
    fn giro(&mut self, events: Vec<egui::Event>) {
        self.ora += 0.05;
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 800.0))),
            time: Some(self.ora),
            events,
            ..Default::default()
        };
        self.app.ingressi(&mut raw);
        let _ = self.ctx.run(raw, |ctx| self.app.mostra(ctx));
    }

    fn dito(&mut self, id: u64, phase: TouchPhase, pos: Pos2) {
        let (device_id, id) = (egui::TouchDeviceId(0), egui::TouchId(id));
        self.giro(vec![egui::Event::Touch { device_id, id, phase, pos, force: None }]);
    }
}

/// Messaggi arrivati, senza quelli di servizio.
fn arrivati(rx: &Receiver<Msg>) -> Vec<String> {
    let mut out = Vec::new();
    while let Ok(m) = rx.recv_timeout(Duration::from_millis(300)) {
        if !matches!(m, Msg::Ping(_)) {
            out.push(format!("{m:?}"));
        }
    }
    out
}

#[test]
fn gesti_e_testo_arrivano_al_pc() {
    let ascolto = TcpListener::bind("127.0.0.1:0").unwrap();
    let indirizzo = ascolto.local_addr().unwrap().to_string();
    let rx = finto_pc(ascolto);
    let dati = std::env::temp_dir().join(format!("astrodesk-android-{}", std::process::id()));
    let ctx = egui::Context::default();
    let app = App::new(&ctx, dati.clone());
    let mut tel = Telefono { ctx, app, ora: 0.0 };
    let ctx = tel.ctx.clone();
    tel.app.connetti(&ctx, &indirizzo, "segreta");

    let limite = Instant::now() + Duration::from_secs(15);
    let mut avvio = Vec::new();
    // La conferma parte appena il fotogramma è decodificato, anche prima che l'interfaccia lo mostri
    while !avvio.iter().any(|m: &String| m == "FrameAck") || !tel.app.in_sessione() {
        assert!(Instant::now() < limite, "nessuna conferma del fotogramma: {avvio:?}");
        tel.giro(vec![]);
        std::thread::sleep(Duration::from_millis(10));
        avvio.extend(rx.try_iter().map(|m| format!("{m:?}")));
    }
    assert!(tel.app.in_sessione());
    assert!(avvio.iter().any(|m| m.starts_with("Hello") && m.contains("h264")), "{avvio:?}");
    let salvato = std::fs::read_to_string(dati.join("impostazioni.json")).unwrap();
    assert!(salvato.contains(&indirizzo) && !salvato.contains("segreta"));

    // L'immagine è larga 400 e alta 200, circa a metà schermo
    let centro = pos2(200.0, 450.0);
    tel.dito(1, TouchPhase::Start, centro);
    tel.dito(1, TouchPhase::End, centro);
    let clic = arrivati(&rx);
    assert_eq!(clic.len(), 3, "{clic:?}");
    assert!(clic[1].starts_with("MouseButton { button: 0, down: true, x: 32767"), "{clic:?}");

    // Pressione lunga: tasto destro, col dito ancora giù
    tel.dito(1, TouchPhase::Start, centro);
    (0..12).for_each(|_| tel.giro(vec![]));
    let destro = arrivati(&rx);
    assert_eq!(destro.len(), 3, "{destro:?}");
    assert!(destro[2].starts_with("MouseButton { button: 1, down: false"), "{destro:?}");
    tel.dito(1, TouchPhase::End, centro);

    // Trascinamento
    tel.dito(1, TouchPhase::Start, centro);
    tel.giro(vec![]);
    tel.dito(1, TouchPhase::Move, pos2(300.0, 450.0));
    tel.dito(1, TouchPhase::End, pos2(300.0, 450.0));
    let tira = arrivati(&rx);
    assert!(tira[1].contains("button: 0, down: true"), "{tira:?}");
    assert!(tira.last().unwrap().contains("button: 0, down: false, x: 49151"), "{tira:?}");

    // Due dita verso il basso: rotella in su
    tel.dito(1, TouchPhase::Start, pos2(150.0, 430.0));
    tel.dito(2, TouchPhase::Start, pos2(250.0, 430.0));
    for n in 1..=8 {
        let y = 430.0 + n as f32 * 6.0;
        tel.dito(1, TouchPhase::Move, pos2(150.0, y));
        tel.dito(2, TouchPhase::Move, pos2(250.0, y));
    }
    tel.dito(1, TouchPhase::End, pos2(150.0, 478.0));
    tel.dito(2, TouchPhase::End, pos2(250.0, 478.0));
    let rotella = arrivati(&rx);
    assert!(
        rotella.iter().any(|m| m.starts_with("Wheel { dx: 0, dy: ") && !m.contains("dy: -")),
        "{rotella:?}"
    );
    assert!(!rotella.iter().any(|m| m.starts_with("MouseButton")), "{rotella:?}");

    // Un tocco sulla barra non deve finire sul PC
    tel.dito(1, TouchPhase::Start, pos2(390.0, 4.0));
    tel.dito(1, TouchPhase::End, pos2(390.0, 4.0));
    assert!(arrivati(&rx).is_empty());

    arrivato(Ingresso::Testo("a\n".into()));
    arrivato(Ingresso::Cancella(1));
    tel.giro(vec![]);
    let tasti = arrivati(&rx);
    let scan: Vec<bool> = ["scan: 30,", "scan: 28,", "scan: 14,"]
        .iter()
        .map(|s| tasti.iter().filter(|m| m.contains(s)).count() == 2)
        .collect();
    assert_eq!((tasti.len(), scan), (6, vec![true; 3]), "{tasti:?}");
    let _ = std::fs::remove_dir_all(dati);
}
