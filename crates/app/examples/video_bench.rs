//! Tempi di codifica e decodifica H.264 a varie risoluzioni e numeri di thread.
//! `cargo run --release --example video_bench`
use astrodesk::video::{Decoder, Encoder};
use std::time::Instant;

/// Immagine in movimento con dettagli fini: il caso difficile per l'encoder.
fn frame(w: usize, h: usize, n: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    for (i, px) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % w, i / w);
        let v = ((x + n * 7) ^ (y + n * 3)) as u8;
        px.copy_from_slice(&[v, (x * 255 / w) as u8, (y * 255 / h) as u8, 255]);
    }
    out
}

fn main() {
    let src = (1920, 1080);
    let frames: Vec<Vec<u8>> = (0..40).map(|n| frame(src.0, src.1, n)).collect();
    for (ow, oh) in [(1920, 1080), (1600, 900), (1280, 720), (960, 540)] {
        for threads in [1, 2, 4] {
            let mut enc = Encoder::scaled(src.0, src.1, ow, oh, 6000, 60).unwrap();
            enc.set_threads(threads);
            let mut dec = Decoder::new().unwrap();
            let (mut te, mut td, mut bytes) = (0f64, 0f64, 0usize);
            for (n, f) in frames.iter().enumerate() {
                let t = Instant::now();
                let (data, _) = enc.encode(f, false).unwrap();
                // I primi due fotogrammi (avvio e cambio delle fette) non contano
                if n >= 2 {
                    te += t.elapsed().as_secs_f64();
                    bytes += data.len();
                }
                let t = Instant::now();
                dec.decode(&data).unwrap();
                if n >= 2 {
                    td += t.elapsed().as_secs_f64();
                }
            }
            let k = (frames.len() - 2) as f64;
            println!(
                "{src:?} -> {ow}x{oh}, {threads} thread: codifica {:.1} ms, decodifica {:.1} ms, {} kB/fotogramma",
                te * 1000.0 / k,
                td * 1000.0 / k,
                (bytes as f64 / k / 1024.0) as usize
            );
        }
    }
}
