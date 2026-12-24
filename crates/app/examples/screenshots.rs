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
            let name = ["home", "settings", "session"][(self.step / 2 - 1).min(2)];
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
                9 => std::process::exit(0),
                2 | 4 | 8 => ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default())),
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
    let mut options = ui::window_options();
    options.viewport = options.viewport.with_active(false).with_inner_size([1120.0, 680.0]);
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
