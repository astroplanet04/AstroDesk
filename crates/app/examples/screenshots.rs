//! Genera le schermate del README con dati inventati, senza catturare lo schermo vero.
//! cargo run --example screenshots -- <desktop-finto.jpg> <larghezza> <altezza> <cartella>

use astro_protocol::*;
use astrodesk::config::{now, Config, Recent};
use astrodesk::ui::{self, Page};
use eframe::egui;
use std::net::TcpListener;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn fake_host(listener: TcpListener, jpeg: Vec<u8>, width: u32, height: u32) {
    let (stream, _) = listener.accept().unwrap();
    let (mut tx, mut rx, _) = handshake_host(stream, &["demo".into()]).unwrap();
    let caps = vec!["jpeg".into(), SEARCH_CAPS.into()];
    let hello = Hello {
        name: "OFFICE-PC".into(),
        os: "windows".into(),
        version: "1.6.0".into(),
        codecs: caps,
        audio: true,
    };
    tx.send(&Msg::Hello(hello)).unwrap();
    tx.send(&Msg::Monitors { list: vec![Monitor { width, height }; 2], current: 0 }).unwrap();
    tx.send(&Msg::Permissions { input: true, clipboard: true, files: true }).unwrap();
    let tiles = vec![Tile { x: 0, y: 0, w: width, h: height, jpeg }];
    tx.send(&Msg::Frame { width, height, tiles }).unwrap();
    while let Ok(msg) = rx.recv() {
        let reply = match msg {
            Msg::Ping(n) => Msg::Pong(n),
            Msg::ListDir(_) => {
                let e = |name: &str, dir, size| Entry { name: name.into(), dir, size };
                let entries = Ok(vec![
                    e("Clients", true, 0),
                    e("Invoices", true, 0),
                    e("Projects", true, 0),
                    e("site-backup.zip", false, 48_300_000),
                    e("price-list-2026.pdf", false, 1_240_000),
                    e("notes.txt", false, 2_100),
                ]);
                Msg::Dir { path: "D:\\Work".into(), entries }
            }
            Msg::Search { id, query, .. } if !query.is_empty() => {
                let h = |path: &str, dir, size| Hit { path: path.into(), dir, size };
                let hits = vec![
                    h("D:\\Work\\Invoices\\2026", true, 0),
                    h("D:\\Work\\Invoices\\2026\\invoice-0142.pdf", false, 184_000),
                    h("D:\\Work\\Invoices\\2026\\invoice-0143.pdf", false, 201_500),
                    h("D:\\Work\\Clients\\Rossi Srl\\invoice-draft.docx", false, 52_300),
                    h("D:\\Work\\Projects\\Website\\assets\\invoice-template.html", false, 9_800),
                ];
                Msg::Found { id, hits, done: true }
            }
            _ => continue,
        };
        if tx.send(&reply).is_err() {
            break;
        }
    }
}

struct Demo {
    app: ui::App,
    addr: String,
    out: String,
    start: Instant,
    step: usize,
}

impl eframe::App for Demo {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let shot = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(img) = shot {
            let name = match self.step {
                2 => "home",
                4 => "settings",
                8 => "session",
                10 => "search",
                _ => "chat",
            };
            let raw: Vec<u8> = img.pixels.iter().flat_map(|c| [c.r(), c.g(), c.b()]).collect();
            let file = format!("{}/{name}.jpg", self.out);
            let enc = jpeg_encoder::Encoder::new_file(file, 95).unwrap();
            enc.encode(&raw, img.width() as u16, img.height() as u16, jpeg_encoder::ColorType::Rgb).unwrap();
        }
        // Ogni passo prepara una pagina oppure la fotografa
        if self.start.elapsed() > Duration::from_millis(900) * (self.step as u32 + 1) {
            self.step += 1;
            match self.step {
                3 => self.app.page = Page::Settings,
                5 => {
                    self.app.page = Page::Home;
                    let addr = self.addr.clone();
                    self.app.connect(ctx, &addr, "demo");
                }
                6 => self.app.show_files(),
                9 => self.app.search_files("invoice"),
                11 => self.app.show_chat(),
                13 => std::process::exit(0),
                2 | 4 | 8 | 10 | 12 => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()))
                }
                _ => {}
            }
        }
        self.app.update(ctx, frame);
        ctx.request_repaint_after(Duration::from_millis(50));
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [image, width, height, out] = args.as_slice() else {
        panic!("servono: immagine larghezza altezza cartella")
    };
    std::env::set_var("ASTRODESK_DATA", std::env::temp_dir().join("astrodesk-demo"));
    let (jpeg, width, height) =
        (std::fs::read(image).unwrap(), width.parse().unwrap(), height.parse().unwrap());
    let listener = TcpListener::bind("127.0.0.5:21118").unwrap();
    let addr = "127.0.0.5".to_string();
    std::thread::spawn(move || fake_host(listener, jpeg, width, height));

    let recent = |target: &str, name: &str, ago| Recent {
        target: target.into(),
        name: name.into(),
        last: now() - ago,
        secret: String::new(),
        trusted: false,
    };
    let mut config = Config {
        id: "123456789".into(),
        relay: "relay.example.com".into(),
        language: "en".into(),
        ..Config::default()
    };
    config.recents = vec![
        recent(&addr, "Office PC", 300),
        recent("192.168.1.20", "Home server", 7_200),
        recent("456789123", "", 90_000),
    ];
    config.add_trusted("Laptop");
    config.trusted[0].last = now() - 3_600;
    let mut options = ui::window_options();
    // Fuori dallo schermo: le schermate si prendono dalla GPU, non serve vederla
    options.viewport = options
        .viewport
        .with_active(false)
        .with_inner_size([1120.0, 680.0])
        .with_position([-4000.0, -4000.0]);
    let out = out.clone();
    eframe::run_native(
        "AstroDesk demo",
        options,
        Box::new(move |cc| {
            let app = ui::App::new(&cc.egui_ctx, config);
            *app.host.temp_password.lock().unwrap() = "k7mq2xza".into();
            *app.host.relay_status.lock().unwrap() = "Online sul relay".into();
            *app.host.direct_status.lock().unwrap() = "Porta 21118 aperta per la rete locale".into();
            app.host.relay_ok.store(true, Ordering::SeqCst);
            app.host.direct_ok.store(true, Ordering::SeqCst);
            Ok(Box::new(Demo { app, addr, out, start: Instant::now(), step: 0 }))
        }),
    )
}
