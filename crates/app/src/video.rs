//! Video H.264 con OpenH264: codifica a bassa latenza e decodifica.

use openh264::encoder::{
    BitRate, Complexity, Encoder as H264Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod,
    RateControlMode, UsageType,
};
use openh264::formats::{BGRA8Source, RGB8Source, RGBSource, YUVBuffer, YUVSource};
use openh264::{OpenH264API, Timestamp};
use rayon::prelude::*;
use std::os::raw::c_int;
use std::time::{Duration, Instant};

/// Ogni quanto arriva un keyframe anche se nessuno lo chiede.
const KEY_EVERY: Duration = Duration::from_secs(10);
const FPS: f32 = 30.0;

/// Codifica fotogrammi BGRA tutti della stessa dimensione.
pub struct Encoder {
    inner: H264Encoder,
    yuv: YUVBuffer,
    /// Larghezza originale, anche dispari: serve a trovare le righe nel BGRA.
    stride: usize,
    kbps: u32,
    started: Instant,
    last_key: Option<Instant>,
    key_every: Duration,
}

impl Encoder {
    /// Le dimensioni dispari perdono l'ultima riga o colonna. None sotto 16 pixel o oltre il 4K
    /// (3840x2160, anche in verticale), che sono i limiti di OpenH264.
    pub fn new(width: usize, height: usize, bitrate_kbps: u32) -> Option<Self> {
        let (w, h) = (width & !1, height & !1);
        if w.min(h) < 16 || w.max(h) > 3840 || w.min(h) > 2160 {
            return None;
        }
        Some(Self {
            inner: create(bitrate_kbps)?,
            yuv: YUVBuffer::new(w, h),
            stride: width,
            kbps: bitrate_kbps,
            started: Instant::now(),
            last_key: None,
            key_every: KEY_EVERY,
        })
    }

    /// Dati Annex B e true se è un keyframe. None se `bgra` è troppo corto o la codifica fallisce.
    pub fn encode(&mut self, bgra: &[u8], force_key: bool) -> Option<(Vec<u8>, bool)> {
        let (width, height) = self.yuv.dimensions();
        if bgra.len() < self.stride * height * 4 {
            return None;
        }
        self.yuv.read_bgra8(Bgra { data: bgra, width, height, stride: self.stride });
        // Il primo fotogramma è già un keyframe
        if self.last_key.is_some_and(|t| force_key || t.elapsed() >= self.key_every) {
            self.inner.force_intra_frame();
        }
        let time = Timestamp::from_millis(self.started.elapsed().as_millis() as u64);
        let stream = self.inner.encode_at(&self.yuv, time).ok()?;
        let key = matches!(stream.frame_type(), FrameType::IDR);
        let mut data = Vec::new();
        stream.write_vec(&mut data);
        if data.is_empty() {
            return None;
        }
        if key {
            self.last_key = Some(Instant::now());
        }
        Some((data, key))
    }

    /// Cambia il bitrate senza interrompere il video.
    pub fn set_bitrate(&mut self, kbps: u32) {
        if kbps == self.kbps {
            return;
        }
        // Il massimo non può mai stare sotto il bitrate: l'ordine dipende dal verso
        let steps = if kbps > self.kbps { [MAX_BITRATE, BITRATE] } else { [BITRATE, MAX_BITRATE] };
        self.kbps = kbps;
        let ok = self.last_key.is_some()
            && steps.iter().all(|&option| {
                let mut info = BitrateInfo { layer: 0, bps: bps(kbps) as c_int };
                unsafe { self.inner.raw_api().set_option(option, (&raw mut info).cast()) == 0 }
            });
        // Non ancora avviato, o cambio rifiutato: un encoder nuovo riparte da un keyframe
        if !ok {
            if let Some(inner) = create(kbps) {
                self.inner = inner;
                self.last_key = None;
            }
        }
    }
}

// Da codec_app_def.h di OpenH264: il crate non esporta questi tipi
const TRACE_LEVEL: c_int = 25;
const BITRATE: c_int = 5;
const MAX_BITRATE: c_int = 6;
#[repr(C)]
struct BitrateInfo {
    layer: c_int,
    bps: c_int,
}

/// Bit al secondo, entro i limiti accettati da OpenH264.
fn bps(kbps: u32) -> u32 {
    kbps.clamp(50, 200_000) * 1000
}

fn create(kbps: u32) -> Option<H264Encoder> {
    let config = EncoderConfig::new()
        .bitrate(BitRate::from_bps(bps(kbps)))
        .rate_control_mode(RateControlMode::Bitrate)
        // Un fotogramma saltato lascerebbe sul video un'immagine vecchia se poi lo schermo resta fermo
        .skip_frames(false)
        .max_frame_rate(FrameRate::from_hz(FPS))
        // Il profilo "schermo" forza un keyframe a ogni cambio di scena, ed è più lento
        .usage_type(UsageType::CameraVideoRealTime)
        .scene_change_detect(false)
        .complexity(Complexity::Low)
        // I keyframe si decidono a tempo: a schermo fermo non si contano fotogrammi
        .intra_frame_period(IntraFramePeriod::auto());
    let mut encoder = H264Encoder::with_api_config(OpenH264API::from_source(), config).ok()?;
    // Il crate zittisce OpenH264 solo dopo l'avvio, che però scrive già un avviso
    let mut quiet: c_int = 0;
    unsafe { encoder.raw_api().set_option(TRACE_LEVEL, (&raw mut quiet).cast()) };
    Some(encoder)
}

/// Vista sui pixel BGRA che salta la colonna in più delle larghezze dispari.
struct Bgra<'a> {
    data: &'a [u8],
    width: usize,
    height: usize,
    stride: usize,
}

impl RGBSource for Bgra<'_> {
    fn dimensions(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn pixel_f32(&self, x: usize, y: usize) -> (f32, f32, f32) {
        let i = (y * self.stride + x) * 4;
        (self.data[i + 2].into(), self.data[i + 1].into(), self.data[i].into())
    }
}

impl RGB8Source for Bgra<'_> {
    fn dimensions_padded(&self) -> (usize, usize) {
        (self.stride, self.height)
    }

    fn rgb8_data(&self) -> &[u8] {
        self.data
    }

    fn pixel_stride(&self) -> usize {
        4
    }

    fn rgb_channel_offsets(&self) -> (usize, usize, usize) {
        (2, 1, 0)
    }
}

impl BGRA8Source for Bgra<'_> {}

pub struct Decoder(openh264::decoder::Decoder);

impl Decoder {
    pub fn new() -> Option<Self> {
        openh264::decoder::Decoder::new().ok().map(Self)
    }

    /// Larghezza, altezza e pixel RGB. None se i dati sono rovinati o manca il keyframe iniziale:
    /// in quel caso va chiesto un nuovo keyframe.
    pub fn decode(&mut self, data: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
        // Per OpenH264 un pacchetto vuoto significa "fine del video"
        if data.is_empty() {
            return None;
        }
        let image = self.0.decode(data).ok()??;
        let (w, h) = image.dimensions();
        let mut rgb = vec![0; w * h * 3];
        if w % 8 == 0 {
            image.write_rgb8(&mut rgb);
        } else {
            to_rgb(&image, w, &mut rgb);
        }
        Some((w, h, rgb))
    }
}

/// Come `write_rgb8`, che però è 4 volte più lento se la larghezza non è multipla di 8 (es. 1366).
fn to_rgb(image: &impl YUVSource, w: usize, rgb: &mut [u8]) {
    let (sy, su, sv) = image.strides();
    let (py, pu, pv) = (image.y(), image.u(), image.v());
    rgb.par_chunks_exact_mut(w * 3).enumerate().for_each(|(row, line)| {
        let y = &py[row * sy..][..w];
        let u = &pu[row / 2 * su..][..w / 2];
        let v = &pv[row / 2 * sv..][..w / 2];
        for (x, px) in line.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            // BT.601 a gamma ridotta, in virgola fissa a 16 bit
            let l = (y[x] as i32 - 16) * 76309 + 32768;
            let (cb, cr) = (u[x / 2] as i32 - 128, v[x / 2] as i32 - 128);
            px[0] = ((l + 104597 * cr) >> 16).clamp(0, 255) as u8;
            px[1] = ((l - 25675 * cb - 53279 * cr) >> 16).clamp(0, 255) as u8;
            px[2] = ((l + 132201 * cb) >> 16).clamp(0, 255) as u8;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sfumatura con righe sottili tipo testo e un quadrato che si muove.
    fn frame(w: usize, h: usize, n: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(w * h * 4);
        let (bx, by) = ((n * 8) % (w - w / 4), (n * 4) % (h - h / 4));
        for y in 0..h {
            for x in 0..w {
                let square = (bx..bx + w / 4).contains(&x) && (by..by + h / 4).contains(&y);
                let text = y % 20 < 10 && x / 2 % 5 == 0 && x > w / 2;
                out.extend_from_slice(&match (square, text) {
                    (true, _) => [40, 90, 220, 255],
                    (_, true) => [20, 20, 20, 255],
                    _ => [(x * 255 / w) as u8, (y * 255 / h) as u8, 128, 255],
                });
            }
        }
        out
    }

    /// Errore medio per canale tra il BGRA di partenza (righe lunghe `stride`) e l'RGB decodificato.
    fn error(bgra: &[u8], stride: usize, (w, h, rgb): &(usize, usize, Vec<u8>)) -> f64 {
        let mut sum = 0u64;
        for y in 0..*h {
            for x in 0..*w {
                let (a, b) = (&bgra[(y * stride + x) * 4..], &rgb[(y * w + x) * 3..]);
                sum += (0..3).map(|c| a[2 - c].abs_diff(b[c]) as u64).sum::<u64>();
            }
        }
        sum as f64 / (w * h * 3) as f64
    }

    #[test]
    fn trenta_fotogrammi_in_movimento() {
        let (w, h) = (640, 360);
        let mut enc = Encoder::new(w, h, 4000).unwrap();
        let mut dec = Decoder::new().unwrap();
        for n in 0..30 {
            let src = frame(w, h, n);
            let (data, key) = enc.encode(&src, n == 20).unwrap();
            assert_eq!(&data[..4], [0, 0, 0, 1]);
            assert_eq!(key, n == 0 || n == 20, "fotogramma {n}");
            // Ogni pacchetto dà subito la sua immagine, senza ritardo
            let out = dec.decode(&data).unwrap();
            assert_eq!((out.0, out.1), (w, h));
            let e = error(&src, w, &out);
            assert!(e < 5.0, "fotogramma {n}: errore medio {e}");
        }
    }

    #[test]
    fn dimensioni_dispari() {
        for (w, h) in [(641, 361), (1367, 769), (17, 17), (101, 64)] {
            let src = frame(w, h, 0);
            let (data, _) = Encoder::new(w, h, 8000).unwrap().encode(&src, false).unwrap();
            let out = Decoder::new().unwrap().decode(&data).unwrap();
            assert_eq!((out.0, out.1), (w & !1, h & !1));
            assert_eq!(out.2.len(), out.0 * out.1 * 3);
            let e = error(&src, w, &out);
            assert!(e < 8.0, "{w}x{h}: errore medio {e}");
        }
    }

    #[test]
    fn dimensioni_e_dati_non_validi() {
        for (w, h) in [(0, 0), (1, 1), (15, 100), (3842, 100), (3000, 3000), (usize::MAX, 16)] {
            assert!(Encoder::new(w, h, 1000).is_none(), "{w}x{h}");
        }
        assert!(Encoder::new(2160, 3840, 1000).is_some());
        let mut enc = Encoder::new(64, 64, 1000).unwrap();
        assert!(enc.encode(&[], true).is_none());
        assert!(enc.encode(&[0; 64 * 64 * 4 - 1], true).is_none());

        let mut dec = Decoder::new().unwrap();
        assert!(dec.decode(&[]).is_none());
        assert!(dec.decode(&[7; 5000]).is_none());
        // Senza keyframe non si vede nulla; dopo averlo ricevuto riparte
        let (key, _) = enc.encode(&frame(64, 64, 0), false).unwrap();
        let (delta, is_key) = enc.encode(&frame(64, 64, 1), false).unwrap();
        assert!(!is_key);
        assert!(dec.decode(&delta).is_none());
        assert!(dec.decode(&key).is_some());
        assert!(dec.decode(&delta).is_some());
    }

    #[test]
    fn keyframe_solo_su_richiesta_o_a_tempo() {
        let mut enc = Encoder::new(320, 240, 2000).unwrap();
        // Scene del tutto diverse non bastano a farne uno
        for n in 0..40u8 {
            let scene: Vec<u8> = (0..320 * 240 * 4).map(|i| (i / 4 * (n as usize + 1)) as u8).collect();
            assert_eq!(enc.encode(&scene, false).unwrap().1, n == 0, "scena {n}");
        }
        enc.key_every = Duration::ZERO;
        let (data, key) = enc.encode(&frame(320, 240, 0), false).unwrap();
        assert!(key);
        // Un keyframe basta a chi si collega a metà
        assert!(Decoder::new().unwrap().decode(&data).is_some());
    }

    #[test]
    fn il_bitrate_cambia_senza_keyframe() {
        let (w, h) = (640, 360);
        let mut enc = Encoder::new(w, h, 1000).unwrap();
        // Isoliamo il cambio di bitrate dai keyframe periodici anche sulle build lente.
        enc.key_every = Duration::MAX;
        let mut dec = Decoder::new().unwrap();
        enc.set_bitrate(6000);
        let mut n = 0;
        let mut second = |enc: &mut Encoder| {
            let mut bytes = 0;
            for _ in 0..60 {
                // Rumore: il contenuto più pesante da comprimere
                let src: Vec<u8> = (0..w * h).flat_map(|_| [rand::random::<u8>(), 128, 128, 0]).collect();
                let (data, key) = enc.encode(&src, false).unwrap();
                assert_eq!(key, n == 0);
                assert!(dec.decode(&data).is_some());
                bytes += data.len();
                n += 1;
            }
            bytes
        };
        let high = second(&mut enc);
        enc.set_bitrate(500);
        let low = second(&mut enc);
        enc.set_bitrate(20_000);
        let higher = second(&mut enc);
        assert!(low * 2 < high && high < higher, "{low} {high} {higher}");
        // I valori estremi non bloccano nulla
        for kbps in [0, u32::MAX, 1, 300_000] {
            enc.set_bitrate(kbps);
            assert!(enc.encode(&frame(w, h, 0), false).is_some(), "{kbps}");
        }
    }

    #[test]
    fn i_dati_rovinati_non_bloccano_il_decoder() {
        let (w, h) = (320, 240);
        let mut enc = Encoder::new(w, h, 2000).unwrap();
        let mut dec = Decoder::new().unwrap();
        for n in 0..300 {
            let (mut data, _) = enc.encode(&frame(w, h, n), n % 50 == 0).unwrap();
            for _ in 0..5 {
                let i = rand::random::<usize>() % data.len();
                data[i] = rand::random();
            }
            data.truncate(rand::random::<usize>() % data.len() + 1);
            dec.decode(&data);
        }
        let src = frame(w, h, 0);
        let (key, _) = enc.encode(&src, true).unwrap();
        // Il primo keyframe può servire solo a chiudere il fotogramma rovinato
        let out = dec.decode(&key).or_else(|| dec.decode(&key)).unwrap();
        assert!(error(&src, w, &out) < 8.0);
    }
}
