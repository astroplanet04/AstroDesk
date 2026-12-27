//! Video H.264 con OpenH264: codifica a bassa latenza e decodifica.
//!
//! La conversione BGRA -> I420 è fatta qui, in parallelo, e può ridurre la risoluzione:
//! con meno pixel servono meno bit e la codifica costa meno, che conta su linee lente.

use eframe::egui::Color32;
use openh264::formats::YUVSource;
use openh264::OpenH264API;
use openh264_sys2::{
    videoFormatI420, videoFrameTypeIDR, ISVCEncoder, ISVCEncoderVtbl, SEncParamExt, SFrameBSInfo,
    SSourcePicture, API, CAMERA_VIDEO_REAL_TIME, CONSTANT_ID, DEBLOCKING_IDC_0, ENCODER_OPTION,
    ENCODER_OPTION_BITRATE, ENCODER_OPTION_DATAFORMAT, ENCODER_OPTION_FRAME_RATE, ENCODER_OPTION_MAX_BITRATE,
    ENCODER_OPTION_TRACE_LEVEL, LOW_COMPLEXITY, RC_BITRATE_MODE, SM_FIXEDSLCNUM_SLICE, SM_SINGLE_SLICE,
    WELS_LOG_QUIET,
};
use rayon::prelude::*;
use std::os::raw::{c_int, c_void};
use std::time::{Duration, Instant};

#[cfg(all(windows, feature = "desktop"))]
#[path = "video_mf.rs"]
mod mf;

/// Keyframe di sicurezza: rari, perché su una linea lenta ognuno è un picco che si vede.
/// Se il decoder perde il filo ne chiede uno lui.
const KEY_EVERY: Duration = Duration::from_secs(120);
/// Limiti di OpenH264 (livello 5.2).
const MAX_SIDE: usize = 3840;
const MAX_SHORT: usize = 2160;

/// Codifica fotogrammi BGRA tutti della stessa dimensione, anche ridotti a una risoluzione più bassa.
pub struct Encoder {
    inner: Raw,
    /// Encoder della scheda video, se scelto con [`Encoder::prefer_hardware`]: al primo errore
    /// si torna a OpenH264 (`inner`) senza interrompere la sessione.
    #[cfg(all(windows, feature = "desktop"))]
    hw: Option<mf::HwEncoder>,
    planes: Planes,
    /// Dimensioni e larghezza riga (in pixel) del BGRA che arriva.
    src: (usize, usize, usize),
    /// Per ogni colonna e riga di arrivo: pixel di partenza e peso del successivo (0..=256).
    cols: Vec<(u32, u32)>,
    rows: Vec<(u32, u32)>,
    kbps: u32,
    fps: u32,
    /// fotogrammi al secondo detti a OpenH264 per il controllo del bitrate
    fps_now: f32,
    threads: u16,
    started: Instant,
    last_key: Option<Instant>,
    key_every: Duration,
}

impl Encoder {
    /// Stessa dimensione, 30 fotogrammi al secondo. Vedi [`Encoder::scaled`].
    pub fn new(width: usize, height: usize, bitrate_kbps: u32) -> Option<Self> {
        Self::scaled(width, height, width, height, bitrate_kbps, 30)
    }

    /// Codifica un BGRA `width` x `height` a `out_w` x `out_h` (arrotondati a numeri pari).
    /// None sotto 16 pixel o oltre il 4K (3840x2160, anche in verticale), i limiti di OpenH264.
    pub fn scaled(
        width: usize,
        height: usize,
        out_w: usize,
        out_h: usize,
        kbps: u32,
        fps: u32,
    ) -> Option<Self> {
        let (w, h) = (out_w & !1, out_h & !1);
        if w.min(h) < 16 || w.max(h) > MAX_SIDE || w.min(h) > MAX_SHORT || width < 2 || height < 2 {
            return None;
        }
        let fps = fps.clamp(1, 240);
        let threads = default_threads(w, h);
        Some(Self {
            inner: Raw::new(w, h, kbps, fps as f32, threads)?,
            #[cfg(all(windows, feature = "desktop"))]
            hw: None,
            planes: Planes::new(w, h),
            src: (width & !1, height & !1, width),
            cols: steps(width & !1, w),
            rows: steps(height & !1, h),
            kbps,
            fps,
            fps_now: fps as f32,
            threads,
            started: Instant::now(),
            last_key: None,
            key_every: KEY_EVERY,
        })
    }

    /// Dimensioni del video codificato.
    pub fn output(&self) -> (usize, usize) {
        (self.planes.w, self.planes.h)
    }

    /// Usa la scheda video se ne ha una capace di H.264 (NVIDIA, AMD, Intel): la CPU resta
    /// libera, utile soprattutto sul PC dove gira un gioco. Vale solo prima del primo fotogramma.
    /// Ritorna il nome dell'encoder hardware scelto.
    pub fn prefer_hardware(&mut self) -> Option<String> {
        #[cfg(all(windows, feature = "desktop"))]
        if self.last_key.is_none() {
            self.hw = mf::HwEncoder::new(self.planes.w, self.planes.h, self.kbps, self.fps);
            return self.hw.as_ref().map(|h| h.name.clone());
        }
        None
    }

    /// Nome dell'encoder hardware in uso, None con OpenH264.
    pub fn hardware(&self) -> Option<&str> {
        #[cfg(all(windows, feature = "desktop"))]
        if let Some(h) = &self.hw {
            return Some(&h.name);
        }
        None
    }

    /// Thread di OpenH264 (1 = nessun parallelismo). Vale solo prima del primo fotogramma.
    pub fn set_threads(&mut self, n: u16) {
        let n = n.clamp(1, 8);
        if self.last_key.is_some() || n == self.threads {
            return;
        }
        if let Some(raw) = Raw::new(self.planes.w, self.planes.h, self.kbps, self.fps_now, n) {
            self.inner = raw;
            self.threads = n;
        }
    }

    /// Dati Annex B e true se è un keyframe. None se `bgra` è troppo corto o la codifica fallisce.
    pub fn encode(&mut self, bgra: &[u8], force_key: bool) -> Option<(Vec<u8>, bool)> {
        let (sw, sh, stride) = self.src;
        if bgra.len() < stride * (sh - 1) * 4 + sw * 4 {
            return None;
        }
        self.planes.fill(bgra, stride, (sw, sh), &self.cols, &self.rows);
        let force = self.last_key.is_some_and(|t| force_key || t.elapsed() >= self.key_every);
        #[cfg(all(windows, feature = "desktop"))]
        if let Some(hw) = self.hw.as_mut() {
            let p = &self.planes;
            match hw.encode(&p.y, &p.u, &p.v, force || self.last_key.is_none(), self.started.elapsed()) {
                Some((data, key)) => {
                    if key {
                        self.last_key = Some(Instant::now());
                    }
                    return Some((data, key));
                }
                None => {
                    // Scheda video bloccata o persa (driver, sessione cambiata): si prosegue con
                    // OpenH264, che parte da un keyframe e il decoder si riallinea
                    self.hw = None;
                    if let Some(raw) = Raw::new(p.w, p.h, self.kbps, self.fps_now, self.threads) {
                        self.inner = raw;
                    }
                    self.last_key = None;
                }
            }
        }
        // Il primo fotogramma è già un keyframe
        if force && self.last_key.is_some() {
            self.inner.force_key();
        }
        let (data, key) = self.inner.encode(&self.planes, self.started.elapsed().as_millis() as i64)?;
        if key {
            self.last_key = Some(Instant::now());
        }
        Some((data, key))
    }

    /// Fotogrammi al secondo reali, per dividere bene il bitrate tra i fotogrammi: se ne arrivano
    /// 30 invece di 60, ognuno può pesare il doppio. Ignora le piccole oscillazioni.
    pub fn set_fps(&mut self, fps: f32) {
        #[cfg(all(windows, feature = "desktop"))]
        if self.hw.is_some() {
            return;
        }
        let mut fps = fps.round().clamp(10.0, self.fps as f32);
        if (fps - self.fps_now).abs() < 5.0 {
            return;
        }
        if self.inner.option(ENCODER_OPTION_FRAME_RATE, &mut fps) {
            self.fps_now = fps;
        }
    }

    /// Cambia il bitrate senza interrompere il video.
    pub fn set_bitrate(&mut self, kbps: u32) {
        if kbps == self.kbps {
            return;
        }
        #[cfg(all(windows, feature = "desktop"))]
        if let Some(hw) = self.hw.as_mut() {
            if hw.set_bitrate(kbps) {
                self.kbps = kbps;
                return;
            }
        }
        // Il massimo non può mai stare sotto il bitrate: l'ordine dipende dal verso
        let steps = if kbps > self.kbps {
            [ENCODER_OPTION_MAX_BITRATE, ENCODER_OPTION_BITRATE]
        } else {
            [ENCODER_OPTION_BITRATE, ENCODER_OPTION_MAX_BITRATE]
        };
        self.kbps = kbps;
        let ok = steps.iter().all(|&option| {
            let mut info = BitrateInfo { layer: 0, bps: bps(kbps) as c_int };
            self.inner.option(option, &mut info)
        });
        // Cambio rifiutato: un encoder nuovo riparte da un keyframe
        if !ok {
            if let Some(raw) = Raw::new(self.planes.w, self.planes.h, kbps, self.fps_now, self.threads) {
                self.inner = raw;
                self.last_key = None;
            }
        }
    }
}

/// Thread per la codifica: uno ogni 1280x720 circa, mai più di metà dei core
/// (sul PC che ospita un gioco la CPU serve anche al gioco). Le immagini piccole non ne hanno
/// bisogno, e ogni fetta deve avere almeno qualche riga di macroblocchi (16 pixel).
fn default_threads(w: usize, h: usize) -> u16 {
    if w * h < 640 * 360 {
        return 1;
    }
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let wanted = (w * h).div_ceil(1280 * 720) + 1;
    wanted.min(cores / 2).min(h / 16 / 4).clamp(1, 4) as u16
}

/// SBitrateInfo di codec_app_def.h: strato 0 (l'unico) e bit al secondo.
#[repr(C)]
struct BitrateInfo {
    layer: c_int,
    bps: c_int,
}

/// Bit al secondo, entro i limiti accettati da OpenH264.
fn bps(kbps: u32) -> u32 {
    kbps.clamp(50, 200_000) * 1000
}

/// OpenH264 usato direttamente. Il crate `openh264` avvia l'encoder con una sola fetta (quindi
/// un solo thread) e cambiarle dopo passa da un reset interno poco collaudato: qui thread e fette
/// ci sono dal primo fotogramma, come in WebRTC.
struct Raw {
    api: OpenH264API,
    encoder: *mut ISVCEncoder,
    vtable: ISVCEncoderVtbl,
    info: Box<SFrameBSInfo>,
}

// L'encoder non è legato al thread che lo crea: serve solo che lo usi uno alla volta (&mut).
unsafe impl Send for Raw {}

impl Raw {
    fn new(w: usize, h: usize, kbps: u32, fps: f32, threads: u16) -> Option<Self> {
        let api = OpenH264API::from_source();
        let mut encoder: *mut ISVCEncoder = std::ptr::null_mut();
        unsafe {
            if api.WelsCreateSVCEncoder(&raw mut encoder) != 0 || encoder.is_null() || (*encoder).is_null() {
                return None;
            }
            let raw = Self { vtable: **encoder, api, encoder, info: Box::default() };
            // Senza, OpenH264 scrive avvisi sulla console già durante l'avvio
            let mut quiet = WELS_LOG_QUIET as c_int;
            raw.option(ENCODER_OPTION_TRACE_LEVEL, &mut quiet);
            let mut p = SEncParamExt::default();
            (raw.vtable.GetDefaultParams?)(raw.encoder, &raw mut p);
            let bits = bps(kbps) as c_int;
            p.iUsageType = CAMERA_VIDEO_REAL_TIME;
            p.iPicWidth = w as c_int;
            p.iPicHeight = h as c_int;
            p.iTargetBitrate = bits;
            p.iRCMode = RC_BITRATE_MODE;
            p.fMaxFrameRate = fps;
            // Un fotogramma saltato lascerebbe un'immagine vecchia se poi lo schermo resta fermo
            p.bEnableFrameSkip = false;
            p.iComplexityMode = LOW_COMPLEXITY;
            // Il profilo "schermo" e il rilevamento dei cambi di scena forzano keyframe: solo a tempo
            p.bEnableSceneChangeDetect = false;
            p.uiIntraPeriod = 0;
            p.eSpsPpsIdStrategy = CONSTANT_ID;
            p.iMultipleThreadIdc = threads;
            p.iSpatialLayerNum = 1;
            p.iTemporalLayerNum = 1;
            p.iLoopFilterDisableIdc = DEBLOCKING_IDC_0 as c_int;
            let layer = &mut p.sSpatialLayers[0];
            layer.iVideoWidth = w as c_int;
            layer.iVideoHeight = h as c_int;
            layer.fFrameRate = fps;
            layer.iSpatialBitrate = bits;
            layer.iMaxSpatialBitrate = bits;
            // Una fetta per thread: OpenH264 lavora in parallelo solo su fette diverse
            layer.sSliceArgument.uiSliceMode =
                if threads > 1 { SM_FIXEDSLCNUM_SLICE } else { SM_SINGLE_SLICE };
            layer.sSliceArgument.uiSliceNum = threads.into();
            if (raw.vtable.InitializeExt?)(raw.encoder, &raw const p) != 0 {
                return None;
            }
            let mut format = videoFormatI420 as c_int;
            raw.option(ENCODER_OPTION_DATAFORMAT, &mut format).then_some(raw)
        }
    }

    /// True se OpenH264 accetta l'opzione.
    fn option<T>(&self, id: ENCODER_OPTION, value: &mut T) -> bool {
        let Some(set) = self.vtable.SetOption else { return false };
        unsafe { set(self.encoder, id, (value as *mut T).cast::<c_void>()) == 0 }
    }

    fn force_key(&self) {
        if let Some(force) = self.vtable.ForceIntraFrame {
            unsafe { force(self.encoder, true) };
        }
    }

    fn encode(&mut self, planes: &Planes, millis: i64) -> Option<(Vec<u8>, bool)> {
        let (sy, su, sv) = planes.strides();
        let source = SSourcePicture {
            iColorFormat: videoFormatI420 as c_int,
            iStride: [sy as c_int, su as c_int, sv as c_int, 0],
            // OpenH264 legge soltanto
            pData: [
                planes.y.as_ptr().cast_mut(),
                planes.u.as_ptr().cast_mut(),
                planes.v.as_ptr().cast_mut(),
                std::ptr::null_mut(),
            ],
            iPicWidth: planes.w as c_int,
            iPicHeight: planes.h as c_int,
            uiTimeStamp: millis,
            bPsnrY: false,
            bPsnrU: false,
            bPsnrV: false,
        };
        let encode = self.vtable.EncodeFrame?;
        let info = &mut *self.info;
        if unsafe { encode(self.encoder, &raw const source, info) } != 0 {
            return None;
        }
        let mut data = Vec::with_capacity(info.iFrameSizeInBytes.max(0) as usize);
        let layers = (info.iLayerNum.max(0) as usize).min(info.sLayerInfo.len());
        for layer in &info.sLayerInfo[..layers] {
            if layer.iNalCount <= 0 || layer.pNalLengthInByte.is_null() || layer.pBsBuf.is_null() {
                continue;
            }
            // Le NAL di uno strato sono una dopo l'altra nello stesso buffer
            let lengths =
                unsafe { std::slice::from_raw_parts(layer.pNalLengthInByte, layer.iNalCount as usize) };
            let total: usize = lengths.iter().map(|&n| n.max(0) as usize).sum();
            data.extend_from_slice(unsafe { std::slice::from_raw_parts(layer.pBsBuf, total) });
        }
        // Fotogramma saltato dal controllo del bitrate: niente da mandare
        (!data.is_empty()).then_some((data, info.eFrameType == videoFrameTypeIDR))
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        unsafe {
            if let Some(uninit) = self.vtable.Uninitialize {
                uninit(self.encoder);
            }
            self.api.WelsDestroySVCEncoder(self.encoder);
        }
    }
}

/// Per ogni pixel di arrivo: pixel di partenza a sinistra e peso (0..=256) di quello a destra.
/// Campiona al centro del pixel, come un ridimensionamento bilineare.
fn steps(from: usize, to: usize) -> Vec<(u32, u32)> {
    (0..to)
        .map(|i| {
            if from == to {
                return (i as u32, 0);
            }
            let pos = ((i as f64 + 0.5) * from as f64 / to as f64 - 0.5).clamp(0.0, (from - 1) as f64);
            let base = pos.floor();
            (base as u32, ((pos - base) * 256.0).round() as u32)
        })
        .collect()
}

/// Immagine I420: luminanza intera, colore a metà risoluzione.
struct Planes {
    w: usize,
    h: usize,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}

impl Planes {
    fn new(w: usize, h: usize) -> Self {
        Self { w, h, y: vec![0; w * h], u: vec![128; w * h / 4], v: vec![128; w * h / 4] }
    }

    /// Converte (e ridimensiona) il BGRA, due righe alla volta su tutti i core.
    fn fill(
        &mut self,
        bgra: &[u8],
        stride: usize,
        (sw, sh): (usize, usize),
        cols: &[(u32, u32)],
        rows: &[(u32, u32)],
    ) {
        let w = self.w;
        let same = (sw, sh) == (self.w, self.h);
        let at = |x: usize, y: usize| -> [i32; 3] {
            let i = (y * stride + x) * 4;
            [bgra[i + 2] as i32, bgra[i + 1] as i32, bgra[i] as i32]
        };
        let sample = |x: usize, y: usize| -> [i32; 3] {
            if same {
                return at(x, y);
            }
            let ((x0, fx), (y0, fy)) = (cols[x], rows[y]);
            let (x0, y0) = (x0 as usize, y0 as usize);
            let (x1, y1) = ((x0 + 1).min(sw - 1), (y0 + 1).min(sh - 1));
            let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
            let (fx, fy) = (fx as i32, fy as i32);
            std::array::from_fn(|k| {
                let top = a[k] * (256 - fx) + b[k] * fx;
                let bottom = c[k] * (256 - fx) + d[k] * fx;
                (top * (256 - fy) + bottom * fy + 32768) >> 16
            })
        };
        self.y
            .par_chunks_exact_mut(w * 2)
            .zip(self.u.par_chunks_exact_mut(w / 2))
            .zip(self.v.par_chunks_exact_mut(w / 2))
            .enumerate()
            .for_each(|(j, ((luma, u), v))| {
                let (top, bottom) = luma.split_at_mut(w);
                for i in 0..w / 2 {
                    let mut sum = [0i32; 3];
                    for (dy, line) in [(0, &mut *top), (1, &mut *bottom)] {
                        for dx in 0..2 {
                            let [r, g, b] = sample(i * 2 + dx, j * 2 + dy);
                            line[i * 2 + dx] = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
                            sum = [sum[0] + r, sum[1] + g, sum[2] + b];
                        }
                    }
                    // BT.601 a gamma ridotta, come la conversione di ritorno nel decoder
                    let [r, g, b] = sum.map(|c| (c + 2) >> 2);
                    u[i] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
                    v[i] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
                }
            });
    }
}

impl YUVSource for Planes {
    fn dimensions(&self) -> (usize, usize) {
        (self.w, self.h)
    }

    fn strides(&self) -> (usize, usize, usize) {
        (self.w, self.w / 2, self.w / 2)
    }

    fn y(&self) -> &[u8] {
        &self.y
    }

    fn u(&self) -> &[u8] {
        &self.u
    }

    fn v(&self) -> &[u8] {
        &self.v
    }
}

pub struct Decoder(openh264::decoder::Decoder);

impl Decoder {
    pub fn new() -> Option<Self> {
        openh264::decoder::Decoder::new().ok().map(Self)
    }

    /// Larghezza, altezza e pixel pronti per una texture. None se i dati sono rovinati o manca
    /// il keyframe iniziale: in quel caso va chiesto un nuovo keyframe.
    pub fn decode(&mut self, data: &[u8]) -> Option<(usize, usize, Vec<Color32>)> {
        // Per OpenH264 un pacchetto vuoto significa "fine del video"
        if data.is_empty() {
            return None;
        }
        let image = self.0.decode(data).ok()??;
        let (w, h) = image.dimensions();
        let mut pixels = vec![Color32::BLACK; w * h];
        if w % 8 == 0 && h >= 2 {
            // Color32 è #[repr(C)] su [u8; 4] (r, g, b, a): la conversione SIMD scrive direttamente lì
            let bytes =
                unsafe { std::slice::from_raw_parts_mut(pixels.as_mut_ptr().cast::<u8>(), w * h * 4) };
            image.write_rgba8(bytes);
        } else {
            to_rgba(&image, w, &mut pixels);
        }
        Some((w, h, pixels))
    }
}

/// YUV -> colori in parallelo, una riga per volta. Serve per le larghezze non multiple di 8
/// (es. 1366), dove `write_rgba8` di OpenH264 perde la SIMD ed è molto più lento.
fn to_rgba(image: &impl YUVSource, w: usize, out: &mut [Color32]) {
    let (sy, su, sv) = image.strides();
    let (py, pu, pv) = (image.y(), image.u(), image.v());
    out.par_chunks_exact_mut(w).enumerate().for_each(|(row, line)| {
        let y = &py[row * sy..][..w];
        let u = &pu[row / 2 * su..][..w.div_ceil(2)];
        let v = &pv[row / 2 * sv..][..w.div_ceil(2)];
        for (x, px) in line.iter_mut().enumerate() {
            // BT.601 a gamma ridotta, in virgola fissa a 16 bit
            let l = (y[x] as i32 - 16) * 76309 + 32768;
            let (cb, cr) = (u[x / 2] as i32 - 128, v[x / 2] as i32 - 128);
            *px = Color32::from_rgb(
                ((l + 104597 * cr) >> 16).clamp(0, 255) as u8,
                ((l - 25675 * cb - 53279 * cr) >> 16).clamp(0, 255) as u8,
                ((l + 132201 * cb) >> 16).clamp(0, 255) as u8,
            );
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

    /// Errore medio per canale tra il BGRA di partenza (righe lunghe `stride`) e l'immagine decodificata.
    fn error(bgra: &[u8], stride: usize, (w, h, px): &(usize, usize, Vec<Color32>)) -> f64 {
        let mut sum = 0u64;
        for y in 0..*h {
            for x in 0..*w {
                let (a, b) = (&bgra[(y * stride + x) * 4..], px[y * w + x].to_array());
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

    /// Encoder della scheda video: ogni fotogramma esce subito, il decoder OpenH264 lo legge e
    /// i keyframe arrivano quando chiesti. Senza encoder hardware (es. CI) non c'è niente da provare.
    #[cfg(all(windows, feature = "desktop"))]
    #[test]
    fn scheda_video() {
        let (w, h) = (1280, 720);
        let mut enc = Encoder::scaled(w, h, w, h, 4000, 60).unwrap();
        let Some(name) = enc.prefer_hardware() else {
            eprintln!("nessun encoder hardware: prova saltata");
            return;
        };
        let mut dec = Decoder::new().unwrap();
        let mut spent = Duration::ZERO;
        for n in 0..90 {
            let src = frame(w, h, n);
            let t = Instant::now();
            let (data, key) = enc.encode(&src, n == 45).expect("codifica");
            spent += t.elapsed();
            assert_eq!(enc.hardware(), Some(name.as_str()), "tornato a OpenH264 al fotogramma {n}");
            assert!(key == (n == 0 || n == 45), "{name}: keyframe {key} al fotogramma {n}");
            let out = dec.decode(&data).unwrap_or_else(|| panic!("{name}: fotogramma {n} non decodificato"));
            assert_eq!((out.0, out.1), (w, h));
            if n % 15 == 0 {
                let e = error(&src, w, &out);
                assert!(e < 10.0, "{name}: errore medio {e} al fotogramma {n}");
            }
        }
        eprintln!("{name}: {:.1} ms a fotogramma", spent.as_secs_f64() * 1000.0 / 90.0);
    }

    #[test]
    fn colori_opachi_in_ordine_rgba() {
        assert_eq!(std::mem::size_of::<Color32>(), 4);
        assert_eq!(Color32::from_rgb(1, 2, 3).to_array(), [1, 2, 3, 255]);
        for w in [640, 642] {
            let src = frame(w, 64, 0);
            let (data, _) = Encoder::new(w, 64, 4000).unwrap().encode(&src, false).unwrap();
            let out = Decoder::new().unwrap().decode(&data).unwrap();
            assert!(out.2.iter().all(|p| p.a() == 255), "{w}");
            assert!(error(&src, w, &out) < 5.0, "{w}");
        }
    }

    #[test]
    fn dimensioni_dispari() {
        for (w, h) in [(641, 361), (1367, 769), (17, 17), (101, 64)] {
            let src = frame(w, h, 0);
            let (data, _) = Encoder::new(w, h, 8000).unwrap().encode(&src, false).unwrap();
            let out = Decoder::new().unwrap().decode(&data).unwrap();
            assert_eq!((out.0, out.1), (w & !1, h & !1));
            assert_eq!(out.2.len(), out.0 * out.1);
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
    fn risoluzione_ridotta() {
        // 1366x768 -> 960x540: come su una linea lenta
        let (w, h) = (1366, 768);
        let mut enc = Encoder::scaled(w, h, 961, 541, 3000, 60).unwrap();
        assert_eq!(enc.output(), (960, 540));
        let mut dec = Decoder::new().unwrap();
        for n in 0..10 {
            let src = frame(w, h, n);
            let (data, _) = enc.encode(&src, false).unwrap();
            let (ow, oh, px) = dec.decode(&data).unwrap();
            assert_eq!((ow, oh), (960, 540));
            // Confronto con il sorgente rimpicciolito a campione: niente righe spostate o colori sbagliati
            let mut sum = 0u64;
            for y in (0..oh).step_by(7) {
                for x in (0..ow).step_by(7) {
                    let (sx, sy) = (x * w / ow, y * h / oh);
                    let a = &src[(sy * w + sx) * 4..];
                    let b = px[y * ow + x].to_array();
                    sum += (0..3).map(|c| a[2 - c].abs_diff(b[c]) as u64).sum::<u64>();
                }
            }
            let count = (oh.div_ceil(7) * ow.div_ceil(7) * 3) as f64;
            assert!((sum as f64 / count) < 12.0, "fotogramma {n}: {}", sum as f64 / count);
        }
        // Anche l'ingrandimento è ammesso, e la sola riduzione verticale
        assert!(Encoder::scaled(320, 240, 640, 480, 1000, 30)
            .unwrap()
            .encode(&frame(320, 240, 0), false)
            .is_some());
        assert!(Encoder::scaled(640, 480, 640, 240, 1000, 30)
            .unwrap()
            .encode(&frame(640, 480, 0), false)
            .is_some());
    }

    #[test]
    fn piu_thread_stesso_video() {
        let (w, h) = (1280, 720);
        for threads in [1, 2, 4] {
            let mut enc = Encoder::scaled(w, h, w, h, 4000, 60).unwrap();
            enc.set_threads(threads);
            let mut dec = Decoder::new().unwrap();
            for n in 0..12 {
                let src = frame(w, h, n);
                let (data, key) = enc.encode(&src, false).unwrap();
                // Cambiare le fette dopo il primo fotogramma non deve far ripartire il video
                assert_eq!(key, n == 0, "{threads} thread, fotogramma {n}");
                let out = dec.decode(&data).unwrap();
                assert!(error(&src, w, &out) < 6.0, "{threads} thread, fotogramma {n}");
            }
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
