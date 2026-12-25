//! Mostra l'app del telefono in una finestra del PC e ne salva le schermate, con un PC finto.
//! cargo run -p astrodesk-android --example anteprima -- <cartella> [it|en] [larghezza] [altezza]

use astro_protocol::*;
use astrodesk_android::app::App;
use astrodesk_android::sistema::{imposta_margini, Margini};
use eframe::egui;
use std::net::TcpListener;
use std::time::{Duration, Instant};

fn finto_pc(ascolto: TcpListener) {
    let (w, h) = (1280usize, 720usize);
    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let riga = x % 80 < 2 || y % 80 < 2;
            rgb.extend(if riga { [90, 110, 140] } else { [(x / 8) as u8, 50, (y / 5) as u8] });
        }
    }
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 85)
        .encode(&rgb, w as u16, h as u16, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    let (flusso, _) = ascolto.accept().unwrap();
    let (mut tx, mut rx, _) = handshake_host(flusso, &["demo".into()]).unwrap();
    let (width, height) = (w as u32, h as u32);
    tx.send(&Msg::Hello(Hello { os: "windows".into(), audio: true, ..Default::default() })).unwrap();
    tx.send(&Msg::Monitors { list: vec![Monitor { width, height }; 2], current: 0 }).unwrap();
    tx.send(&Msg::Waiting).unwrap();
    std::thread::sleep(Duration::from_millis(1600));
    tx.send(&Msg::Accepted).unwrap();
    tx.send(&Msg::Frame { width, height, tiles: vec![Tile { x: 0, y: 0, w: width, h: height, jpeg }] })
        .unwrap();
    tx.send(&Msg::Notice("Serve il servizio di AstroDesk sul PC remoto".into())).unwrap();
    while let Ok(m) = rx.recv() {
        if let Msg::Ping(n) = m {
            let _ = tx.send(&Msg::Pong(n));
        }
    }
}

struct Demo {
    app: App,
    indirizzo: String,
    cartella: String,
    inizio: Instant,
    passo: usize,
    tocca: Option<egui::Pos2>,
}

impl eframe::App for Demo {
    fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
        if let Some(pos) = self.tocca.take() {
            raw.events.push(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                let (button, modifiers) = (egui::PointerButton::Primary, Default::default());
                raw.events.push(egui::Event::PointerButton { pos, button, pressed, modifiers });
            }
        }
        self.app.ingressi(raw);
    }

    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let foto = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(img) = foto {
            let rgb: Vec<u8> = img.pixels.iter().flat_map(|c| [c.r(), c.g(), c.b()]).collect();
            let file = format!("{}/{}.jpg", self.cartella, self.passo);
            jpeg_encoder::Encoder::new_file(file, 92)
                .unwrap()
                .encode(&rgb, img.width() as u16, img.height() as u16, jpeg_encoder::ColorType::Rgb)
                .unwrap();
        }
        if self.inizio.elapsed() > Duration::from_millis(700) * (self.passo as u32 + 1) {
            self.passo += 1;
            match self.passo {
                // 1 inizio, 3 attesa, 5 sessione, 7 tastiera aperta
                1 | 3 | 5 | 7 => ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default())),
                2 => {
                    let dove = self.indirizzo.clone();
                    self.app.connetti(ctx, &dove, "demo");
                }
                6 => {
                    let k = ctx.pixels_per_point();
                    imposta_margini(Margini { sopra: 24.0 * k, sotto: 240.0 * k, ..Default::default() });
                    // pulsante Tastiera, accanto a Disconnetti
                    self.tocca = Some(egui::pos2(170.0, 54.0));
                }
                9 => std::process::exit(0),
                _ => {}
            }
        }
        self.app.mostra(ctx);
        ctx.request_repaint_after(Duration::from_millis(50));
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cartella = args.first().expect("serve la cartella delle schermate").clone();
    let numero = |i: usize, base: f32| args.get(i).and_then(|v| v.parse().ok()).unwrap_or(base);
    let lato = [numero(2, 390.0), numero(3, 780.0)];
    astrodesk::ui::i18n::set(args.get(1).map_or("it", |l| l));
    let ascolto = TcpListener::bind("127.0.0.1:0").unwrap();
    let indirizzo = ascolto.local_addr().unwrap().to_string();
    std::thread::spawn(move || finto_pc(ascolto));
    imposta_margini(Margini { sopra: 24.0, ..Default::default() });
    let dati = std::env::temp_dir().join("astrodesk-anteprima");
    let viewport = egui::ViewportBuilder::default().with_inner_size(lato).with_active(false);
    eframe::run_native(
        "AstroDesk Android",
        eframe::NativeOptions { viewport, ..Default::default() },
        Box::new(move |cc| {
            let app = App::new(&cc.egui_ctx, dati);
            Ok(Box::new(Demo { app, indirizzo, cartella, inizio: Instant::now(), passo: 0, tocca: None }))
        }),
    )
}
