//! Audio del PC controllato: cattura (loopback), formato di rete IMA ADPCM e riproduzione.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};

/// Frequenza dell'audio in rete.
const FREQ_RETE: u32 = 24_000;
/// Frame per blocco: 20 ms.
const FRAME_BLOCCO: usize = FREQ_RETE as usize / 50;
/// Sotto questa ampiezza un blocco è silenzio (circa -66 dBFS).
const SOGLIA_SILENZIO: u16 = 16;
/// Blocchi muti inviati dopo un suono (200 ms): senza, le pause brevi sparirebbero in riproduzione.
const CODA_SILENZIO: u8 = 10;
/// Un blocco più grande di così non è legittimo.
const MAX_DATI: usize = 16 * 1024;

/// Un blocco pronto per `Msg::Audio`.
#[derive(Debug, Clone)]
pub struct Chunk {
    pub rate: u32,
    pub channels: u8,
    pub data: Vec<u8>,
}

// ---------------------------------------------------------------- IMA ADPCM

#[rustfmt::skip]
const PASSI: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88,
    97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658,
    724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660,
    4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818,
    18500, 20350, 22385, 24623, 27086, 29794, 32767,
];
const VARIAZIONI: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];
/// Intestazione per canale: predittore (i16), indice del passo, flag.
const TESTA: usize = 4;

#[derive(Clone, Copy, Default)]
struct Stato {
    valore: i32,
    indice: i32,
}

impl Stato {
    fn decodifica(&mut self, codice: u8) -> i16 {
        let passo = PASSI[self.indice as usize];
        let mut delta = passo >> 3;
        if codice & 4 != 0 {
            delta += passo;
        }
        if codice & 2 != 0 {
            delta += passo >> 1;
        }
        if codice & 1 != 0 {
            delta += passo >> 2;
        }
        if codice & 8 != 0 {
            delta = -delta;
        }
        self.valore = (self.valore + delta).clamp(i16::MIN as i32, i16::MAX as i32);
        self.indice = (self.indice + VARIAZIONI[(codice & 7) as usize]).clamp(0, 88);
        self.valore as i16
    }

    fn codifica(&mut self, campione: i16) -> u8 {
        let mut passo = PASSI[self.indice as usize];
        let mut diff = campione as i32 - self.valore;
        let mut codice = 0;
        if diff < 0 {
            codice = 8;
            diff = -diff;
        }
        for bit in [4, 2, 1] {
            if diff >= passo {
                codice |= bit;
                diff -= passo;
            }
            passo >>= 1;
        }
        // il codificatore segue esattamente il decodificatore
        self.decodifica(codice);
        codice
    }
}

/// Codifica campioni interlacciati (1 o 2 canali). Ogni blocco contiene il proprio stato iniziale.
pub fn encode_adpcm(samples: &[i16], channels: u8) -> Vec<u8> {
    let canali = channels as usize;
    if !(1..=2).contains(&canali) || samples.len() < canali {
        return Vec::new();
    }
    let samples = &samples[..samples.len() - samples.len() % canali];
    let mut stati = [Stato::default(); 2];
    let mut out = Vec::with_capacity(TESTA * canali + samples.len().div_ceil(2));
    for (c, stato) in stati.iter_mut().enumerate().take(canali) {
        stato.valore = samples[c] as i32;
        // passo iniziale stimato dalle prime variazioni, per non dover rincorrere il segnale
        let primi: Vec<i32> = samples[c..].iter().step_by(canali).take(32).map(|&s| s as i32).collect();
        let somma: i32 = primi.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
        let media = somma / (primi.len() as i32 - 1).max(1);
        stato.indice = PASSI.iter().position(|&p| p >= media).unwrap_or(88) as i32;
        out.extend_from_slice(&samples[c].to_le_bytes());
        // flag: l'ultimo nibble è di riempimento
        out.extend_from_slice(&[stato.indice as u8, (samples.len() % 2) as u8]);
    }
    for (i, coppia) in samples.chunks(2).enumerate() {
        let mut byte = 0;
        for (j, &s) in coppia.iter().enumerate() {
            byte |= stati[(i * 2 + j) % canali].codifica(s) << (4 * j);
        }
        out.push(byte);
    }
    out
}

/// Decodifica un blocco; dati non validi danno un vettore vuoto.
pub fn decode_adpcm(data: &[u8], channels: u8) -> Vec<i16> {
    let canali = channels as usize;
    if !(1..=2).contains(&canali) || data.len() < TESTA * canali {
        return Vec::new();
    }
    let (testa, corpo) = data.split_at(TESTA * canali);
    let mut stati = [Stato::default(); 2];
    for (stato, t) in stati.iter_mut().zip(testa.as_chunks::<TESTA>().0) {
        stato.valore = i16::from_le_bytes([t[0], t[1]]) as i32;
        stato.indice = (t[2] as i32).min(88);
    }
    let mut n = (corpo.len() * 2).saturating_sub((testa[3] & 1) as usize);
    n -= n % canali;
    (0..n).map(|i| stati[i % canali].decodifica((corpo[i / 2] >> (4 * (i % 2))) & 0x0f)).collect()
}

// ---------------------------------------------------------------- conversioni

/// Suddivisioni di un campione d'ingresso nella tabella del filtro.
const FASI: usize = 256;

/// Ricampionatore a flusso (sinc con finestra di Hann), su campioni interlacciati.
pub struct Resampler {
    canali: usize,
    /// frame d'ingresso per ogni frame d'uscita
    passo: f64,
    pos: f64,
    mezzo: usize,
    tabella: Vec<f32>,
    buf: Vec<f32>,
}

impl Resampler {
    pub fn new(rate_in: u32, rate_out: u32, channels: u8) -> Self {
        let canali = (channels as usize).max(1);
        let passo = rate_in.max(1) as f64 / rate_out.max(1) as f64;
        // taglio sotto la metà della frequenza più bassa, contro l'aliasing
        let taglio = (1.0 / passo).min(1.0) * 0.92;
        let mezzo = if rate_in == rate_out { 0 } else { (8.0 / taglio).ceil() as usize };
        let mut tabella = Vec::with_capacity((FASI + 1) * mezzo * 2);
        for fase in 0..=FASI {
            let inizio = tabella.len();
            for k in 0..mezzo * 2 {
                let x = k as f64 - (mezzo as f64 - 1.0) - fase as f64 / FASI as f64;
                let a = std::f64::consts::PI * taglio * x;
                let sinc = if a.abs() < 1e-9 { 1.0 } else { a.sin() / a };
                let finestra = 0.5 + 0.5 * (std::f64::consts::PI * x / mezzo as f64).cos();
                tabella.push((sinc * finestra) as f32);
            }
            let somma: f32 = tabella[inizio..].iter().sum();
            tabella[inizio..].iter_mut().for_each(|p| *p /= somma);
        }
        let storia = mezzo.saturating_sub(1);
        Resampler { canali, passo, pos: storia as f64, mezzo, tabella, buf: vec![0.0; storia * canali] }
    }

    /// Aggiunge a `out` i frame ricavati da `input` (frame interi).
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.mezzo == 0 {
            out.extend_from_slice(input);
            return;
        }
        self.buf.extend_from_slice(input);
        let (ch, tap) = (self.canali, self.mezzo * 2);
        let frame = self.buf.len() / ch;
        while (self.pos as usize) + self.mezzo < frame {
            let i = self.pos as usize;
            let fase = ((self.pos - i as f64) * FASI as f64).round() as usize;
            let pesi = &self.tabella[fase * tap..(fase + 1) * tap];
            let primo = (i + 1 - self.mezzo) * ch;
            for c in 0..ch {
                out.push(pesi.iter().enumerate().map(|(k, p)| p * self.buf[primo + k * ch + c]).sum());
            }
            self.pos += self.passo;
        }
        // tiene solo la storia che serve al filtro
        let via = (self.pos as usize + 1).saturating_sub(self.mezzo).min(frame);
        self.buf.drain(..via * ch);
        self.pos -= via as f64;
    }
}

/// Cambia il numero di canali; con 5.1 e 7.1 il centrale (dialoghi) finisce su sinistra e destra.
fn mappa_canali(input: &[f32], da: usize, a: usize, out: &mut Vec<f32>) {
    for f in input.chunks_exact(da) {
        let (l, r) = match da {
            1 => (f[0], f[0]),
            6 | 8 => (f[0] + 0.707 * f[2], f[1] + 0.707 * f[2]),
            _ => (f[0], f[1]),
        };
        if a == 1 {
            out.push((l + r) * 0.5);
        } else {
            out.extend_from_slice(&[l, r]);
            out.resize(out.len() + a - 2, 0.0);
        }
    }
}

/// Dal formato del dispositivo ai blocchi di rete.
struct Impacchettatore {
    da: usize,
    a: usize,
    ricampiona: Resampler,
    avanzo: Vec<i16>,
    muti_concessi: u8,
}

impl Impacchettatore {
    fn new(rate: u32, canali: usize) -> Self {
        let a = canali.min(2);
        let ricampiona = Resampler::new(rate, FREQ_RETE, a as u8);
        Impacchettatore { da: canali, a, ricampiona, avanzo: Vec::new(), muti_concessi: 0 }
    }

    fn push(&mut self, input: &[f32], mut emetti: impl FnMut(Chunk)) {
        let (mut mappati, mut pronti) = (Vec::new(), Vec::new());
        mappa_canali(input, self.da, self.a, &mut mappati);
        self.ricampiona.process(&mappati, &mut pronti);
        self.avanzo.extend(pronti.iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16));
        let lungo = FRAME_BLOCCO * self.a;
        let mut letti = 0;
        for blocco in self.avanzo.chunks_exact(lungo) {
            letti += lungo;
            if blocco.iter().any(|s| s.unsigned_abs() >= SOGLIA_SILENZIO) {
                self.muti_concessi = CODA_SILENZIO;
            } else if self.muti_concessi > 0 {
                self.muti_concessi -= 1;
            } else {
                continue;
            }
            let channels = self.a as u8;
            emetti(Chunk { rate: FREQ_RETE, channels, data: encode_adpcm(blocco, channels) });
        }
        self.avanzo.drain(..letti);
    }
}

/// Coda di riproduzione: accumula un piccolo anticipo e non lascia crescere il ritardo.
struct Jitter {
    rate: u32,
    canali: usize,
    coda: VecDeque<f32>,
    attivo: bool,
    attesa: usize,
}

impl Jitter {
    fn new(rate: u32, canali: usize) -> Self {
        Jitter { rate, canali, coda: VecDeque::new(), attivo: false, attesa: 0 }
    }

    fn campioni(&self, ms: usize) -> usize {
        self.rate as usize * ms / 1000 * self.canali
    }

    fn accoda(&mut self, campioni: &[f32]) {
        self.coda.extend(campioni);
        // troppo ritardo: via i campioni vecchi
        if self.coda.len() > self.campioni(250) {
            let via = self.coda.len() - self.campioni(80);
            self.coda.drain(..via);
        }
    }

    fn estrai(&mut self, out: &mut [f32]) {
        out.fill(0.0);
        if !self.attivo {
            if self.coda.is_empty() {
                return;
            }
            // parte con 80 ms in coda, o comunque dopo 120 ms (suoni più corti dell'anticipo)
            self.attesa += out.len();
            if self.coda.len() < self.campioni(80) && self.attesa < self.campioni(120) {
                return;
            }
            self.attivo = true;
        }
        let n = out.len().min(self.coda.len());
        for (o, s) in out.iter_mut().zip(self.coda.drain(..n)) {
            *o = s;
        }
        if self.coda.is_empty() {
            self.attivo = false;
            self.attesa = 0;
        }
    }
}

// ---------------------------------------------------------------- stream

fn blocca<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn dispositivo_uscita() -> Option<cpal::Device> {
    #[cfg(windows)]
    {
        // CPAL 0.16 conserva l'enumeratore WASAPI globale anche quando il primo
        // thread di sessione termina. Manteniamo il suo MTA per tutta la vita del processo.
        static MTA: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !MTA.get_or_init(|| {
            #[link(name = "ole32")]
            unsafe extern "system" {
                fn CoIncrementMTAUsage(cookie: *mut *mut std::ffi::c_void) -> i32;
            }
            let mut cookie = std::ptr::null_mut();
            unsafe { CoIncrementMTAUsage(&mut cookie) >= 0 }
        }) {
            return None;
        }
    }
    cpal::default_host().default_output_device()
}

fn uscita_predefinita() -> Option<String> {
    dispositivo_uscita()?.name().ok()
}

/// Ferma il thread dello stream quando viene droppato.
struct Motore(Arc<AtomicBool>);

impl Drop for Motore {
    fn drop(&mut self) {
        // niente join: chi droppa può avere un lock che serve a `on_chunk`
        self.0.store(true, Ordering::SeqCst);
    }
}

/// `cpal::Stream` non è `Send`: vive su un thread suo, che lo ricrea se va in errore o se cambia
/// l'uscita predefinita. `giro` non deve bloccare più di qualche decina di ms.
fn avvia_thread(
    apri: impl Fn(Arc<AtomicBool>) -> Option<cpal::Stream> + Send + 'static,
    mut giro: impl FnMut(&AtomicBool) + Send + 'static,
) -> Option<Motore> {
    let stop = Arc::new(AtomicBool::new(false));
    let fermo = stop.clone();
    let (esito, atteso) = mpsc::channel();
    thread::Builder::new()
        .name("audio".into())
        .spawn(move || {
            let rotto = Arc::new(AtomicBool::new(false));
            let mut nome = uscita_predefinita();
            let mut stream = apri(rotto.clone());
            let _ = esito.send(stream.is_some());
            if stream.is_none() {
                return;
            }
            let mut controllo = Instant::now();
            while !fermo.load(Ordering::SeqCst) {
                giro(&fermo);
                if controllo.elapsed() >= Duration::from_secs(2) {
                    controllo = Instant::now();
                    let ora = uscita_predefinita();
                    if rotto.swap(false, Ordering::SeqCst) || stream.is_none() || ora != nome {
                        nome = ora;
                        drop(stream.take());
                        stream = apri(rotto.clone());
                    }
                }
            }
        })
        .ok()?;
    atteso.recv().ok()?.then(|| Motore(stop))
}

// ---------------------------------------------------------------- cattura

/// Windows: il dispositivo di uscita, aperto come ingresso, va in loopback.
#[cfg(windows)]
fn sorgente() -> Option<(cpal::Device, cpal::SupportedStreamConfig)> {
    let d = dispositivo_uscita()?;
    let c = d.default_output_config().ok()?;
    Some((d, c))
}

/// macOS non permette il loopback senza un driver virtuale; il telefono controlla e basta.
#[cfg(any(target_os = "macos", target_os = "android"))]
fn sorgente() -> Option<(cpal::Device, cpal::SupportedStreamConfig)> {
    None
}

/// Linux: un ingresso "monitor" di PulseAudio/PipeWire, se ALSA lo espone.
#[cfg(not(any(windows, target_os = "macos", target_os = "android")))]
fn sorgente() -> Option<(cpal::Device, cpal::SupportedStreamConfig)> {
    let mut ingressi = cpal::default_host().input_devices().ok()?;
    let d = ingressi.find(|d| d.name().is_ok_and(|n| n.to_lowercase().contains("monitor")))?;
    let c = d.default_input_config().ok()?;
    Some((d, c))
}

fn apri_ingresso<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    invio: SyncSender<Chunk>,
    rotto: Arc<AtomicBool>,
) -> Option<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let mut blocchi = Impacchettatore::new(config.sample_rate.0, config.channels as usize);
    let mut float = Vec::new();
    device
        .build_input_stream(
            config,
            move |dati: &[T], _: &_| {
                float.clear();
                float.extend(dati.iter().map(|&s| f32::from_sample(s)));
                // se chi invia è lento il blocco si perde: meglio che accumulare ritardo
                blocchi.push(&float, |c| drop(invio.try_send(c)));
            },
            move |_| rotto.store(true, Ordering::SeqCst),
            None,
        )
        .ok()
}

fn apri_cattura(invio: SyncSender<Chunk>, rotto: Arc<AtomicBool>) -> Option<cpal::Stream> {
    let (device, supportata) = sorgente()?;
    let formato = supportata.sample_format();
    let config = supportata.config();
    if config.channels == 0 || !(8_000..=384_000).contains(&config.sample_rate.0) {
        return None;
    }
    let stream = match formato {
        SampleFormat::F32 => apri_ingresso::<f32>(&device, &config, invio, rotto),
        SampleFormat::I16 => apri_ingresso::<i16>(&device, &config, invio, rotto),
        SampleFormat::U16 => apri_ingresso::<u16>(&device, &config, invio, rotto),
        SampleFormat::I32 => apri_ingresso::<i32>(&device, &config, invio, rotto),
        _ => None,
    }?;
    stream.play().ok()?;
    Some(stream)
}

/// L'audio di sistema si può catturare su questo PC?
pub fn available() -> bool {
    sorgente().is_some()
}

/// Cattura l'audio riprodotto dal sistema finché non viene droppata.
pub struct Capture {
    _motore: Motore,
}

impl Capture {
    /// `on_chunk` gira sul thread della cattura; dopo il drop non viene più chiamata
    /// (salvo la chiamata eventualmente già in corso). `None` se il loopback non è disponibile.
    pub fn start(mut on_chunk: impl FnMut(Chunk) + Send + 'static) -> Option<Capture> {
        // al massimo mezzo secondo in attesa di invio
        let (invio, arrivo) = mpsc::sync_channel(25);
        let motore = avvia_thread(
            move |rotto| apri_cattura(invio.clone(), rotto),
            move |fermo| match arrivo.recv_timeout(Duration::from_millis(50)) {
                Ok(c) if !fermo.load(Ordering::SeqCst) => on_chunk(c),
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => thread::sleep(Duration::from_millis(50)),
            },
        )?;
        Some(Capture { _motore: motore })
    }
}

// ---------------------------------------------------------------- riproduzione

fn apri_uscita<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    jitter: Arc<Mutex<Jitter>>,
    rotto: Arc<AtomicBool>,
) -> Option<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let mut float = Vec::new();
    device
        .build_output_stream(
            config,
            move |dati: &mut [T], _: &_| {
                float.resize(dati.len(), 0.0);
                blocca(&jitter).estrai(&mut float);
                for (d, s) in dati.iter_mut().zip(&float) {
                    *d = T::from_sample(s.clamp(-1.0, 1.0));
                }
            },
            move |_| rotto.store(true, Ordering::SeqCst),
            None,
        )
        .ok()
}

fn apri_riproduzione(jitter: &Arc<Mutex<Jitter>>, rotto: Arc<AtomicBool>) -> Option<cpal::Stream> {
    let device = dispositivo_uscita()?;
    let supportata = device.default_output_config().ok()?;
    let formato = supportata.sample_format();
    let config = supportata.config();
    let (rate, canali) = (config.sample_rate.0, config.channels as usize);
    if canali == 0 || !(8_000..=384_000).contains(&rate) {
        return None;
    }
    *blocca(jitter) = Jitter::new(rate, canali);
    let jitter = jitter.clone();
    let stream = match formato {
        SampleFormat::F32 => apri_uscita::<f32>(&device, &config, jitter, rotto),
        SampleFormat::I16 => apri_uscita::<i16>(&device, &config, jitter, rotto),
        SampleFormat::U16 => apri_uscita::<u16>(&device, &config, jitter, rotto),
        SampleFormat::I32 => apri_uscita::<i32>(&device, &config, jitter, rotto),
        _ => None,
    }?;
    stream.play().ok()?;
    Some(stream)
}

/// Ricampionatore in uso, con il formato (rate, canali, rate d'uscita) per cui è fatto.
type Conversione = ((u32, u8, u32), Resampler);

/// Riproduce i blocchi ricevuti sull'uscita predefinita.
pub struct Player {
    jitter: Arc<Mutex<Jitter>>,
    conversione: Mutex<Option<Conversione>>,
    _motore: Motore,
}

impl Player {
    pub fn new() -> Option<Player> {
        let jitter = Arc::new(Mutex::new(Jitter::new(48_000, 2)));
        let condiviso = jitter.clone();
        let motore = avvia_thread(
            move |rotto| apri_riproduzione(&condiviso, rotto),
            |_| thread::sleep(Duration::from_millis(50)),
        )?;
        Some(Player { jitter, conversione: Mutex::new(None), _motore: motore })
    }

    /// Decodifica e accoda un blocco; i blocchi non validi vengono ignorati.
    pub fn push(&self, rate: u32, channels: u8, data: &[u8]) {
        // i valori arrivano dalla rete: limiti stretti, per non allocare a dismisura
        if !(8_000..=96_000).contains(&rate) || data.len() > MAX_DATI {
            return;
        }
        let pcm: Vec<f32> = decode_adpcm(data, channels).iter().map(|&s| s as f32 / 32768.0).collect();
        if pcm.is_empty() {
            return;
        }
        let mut conversione = blocca(&self.conversione);
        let (rate_out, canali_out) = {
            let j = blocca(&self.jitter);
            (j.rate, j.canali)
        };
        let chiave = (rate, channels, rate_out);
        if conversione.as_ref().is_none_or(|c| c.0 != chiave) {
            *conversione = Some((chiave, Resampler::new(rate, rate_out, channels)));
        }
        let Some((_, ricampiona)) = conversione.as_mut() else { return };
        let (mut pronti, mut mappati) = (Vec::new(), Vec::new());
        ricampiona.process(&pcm, &mut pronti);
        mappa_canali(&pronti, channels as usize, canali_out, &mut mappati);
        let mut j = blocca(&self.jitter);
        // il dispositivo può essere cambiato nel frattempo
        if (j.rate, j.canali) == (rate_out, canali_out) {
            j.accoda(&mappati);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn seno(freq: f32, rate: u32, canali: usize, frame: usize, ampiezza: f32) -> Vec<f32> {
        (0..frame)
            .flat_map(|i| {
                let v = (TAU * freq * i as f32 / rate as f32).sin() * ampiezza;
                std::iter::repeat_n(v, canali)
            })
            .collect()
    }

    fn i16s(v: &[f32]) -> Vec<i16> {
        v.iter().map(|s| (s * 32767.0) as i16).collect()
    }

    fn snr(originale: &[i16], decodificato: &[i16]) -> f64 {
        let segnale: f64 = originale.iter().map(|&s| (s as f64).powi(2)).sum();
        let rumore: f64 =
            originale.iter().zip(decodificato).map(|(&a, &b)| (a as f64 - b as f64).powi(2)).sum();
        10.0 * (segnale / rumore.max(1.0)).log10()
    }

    /// Ampiezza della componente a `freq` in un segnale mono.
    fn componente(v: &[f32], freq: f32, rate: u32) -> f32 {
        let (mut s, mut c) = (0.0, 0.0);
        for (i, x) in v.iter().enumerate() {
            let fase = TAU * freq * i as f32 / rate as f32;
            s += x * fase.sin();
            c += x * fase.cos();
        }
        2.0 * (s * s + c * c).sqrt() / v.len() as f32
    }

    #[test]
    fn adpcm_andata_e_ritorno() {
        for canali in [1, 2] {
            for ampiezza in [0.01, 0.5, 1.0] {
                let originale = i16s(&seno(440.0, FREQ_RETE, canali, 4800, ampiezza));
                // blocco per blocco, come in rete
                let decodificato: Vec<i16> = originale
                    .chunks(FRAME_BLOCCO * canali)
                    .flat_map(|b| decode_adpcm(&encode_adpcm(b, canali as u8), canali as u8))
                    .collect();
                assert_eq!(decodificato.len(), originale.len());
                let db = snr(&originale, &decodificato);
                assert!(db > 20.0, "{canali} canali, ampiezza {ampiezza}: {db:.1} dB");
            }
        }
        assert_eq!(encode_adpcm(&[0; FRAME_BLOCCO * 2], 2).len(), 2 * TESTA + FRAME_BLOCCO);
    }

    #[test]
    fn adpcm_casi_limite() {
        assert!(encode_adpcm(&[], 1).is_empty());
        assert!(encode_adpcm(&[1], 2).is_empty());
        assert!(encode_adpcm(&[1, 2], 0).is_empty());
        assert!(encode_adpcm(&[1, 2, 3], 3).is_empty());
        assert_eq!(decode_adpcm(&encode_adpcm(&[5, 6, 7], 1), 1).len(), 3);
        assert_eq!(decode_adpcm(&encode_adpcm(&[5; 100_001], 1), 1).len(), 100_001);
        assert!(decode_adpcm(&[], 1).is_empty());
        assert!(decode_adpcm(&[0; 7], 2).is_empty());
        assert!(decode_adpcm(&[0; 64], 0).is_empty());
        assert!(decode_adpcm(&[0; 64], 200).is_empty());
        // indice e flag assurdi non devono andare in panico
        assert_eq!(decode_adpcm(&[0xff; 4], 1).len(), 0);
        assert_eq!(decode_adpcm(&[0xff; 100], 2).len(), 182);
    }

    #[test]
    fn ricampionamento_conserva_la_frequenza() {
        for (da, a) in [(48_000, 24_000), (44_100, 24_000), (24_000, 48_000), (24_000, 44_100)] {
            let ingresso = seno(440.0, da, 2, da as usize, 0.5);
            let mut r = Resampler::new(da, a, 2);
            let mut out = Vec::new();
            // a pezzi di misura irregolare, come dai driver
            for pezzo in ingresso.chunks(2 * 441) {
                r.process(pezzo, &mut out);
            }
            assert!((out.len() as i64 / 2 - a as i64).abs() < 64, "{da}->{a}: {} frame", out.len() / 2);
            let sinistra: Vec<f32> = out.iter().step_by(2).copied().collect();
            let livello = componente(&sinistra[1000..sinistra.len() - 1000], 440.0, a);
            assert!((livello - 0.5).abs() < 0.02, "{da}->{a}: ampiezza {livello}");
        }
    }

    #[test]
    fn ricampionamento_senza_aliasing() {
        // 15 kHz non sta in 24 kHz: deve sparire, non ripiegarsi a 9 kHz
        let mut out = Vec::new();
        Resampler::new(48_000, 24_000, 1).process(&seno(15_000.0, 48_000, 1, 48_000, 0.5), &mut out);
        assert!(componente(&out[1000..], 9_000.0, 24_000) < 0.01);
    }

    fn blocchi(p: &mut Impacchettatore, v: &[f32]) -> Vec<Chunk> {
        let mut out = Vec::new();
        p.push(v, |c| out.push(c));
        out
    }

    #[test]
    fn silenzio_scartato() {
        let mut p = Impacchettatore::new(48_000, 2);
        assert!(blocchi(&mut p, &vec![0.0; 48_000 * 2]).is_empty());
        assert!(blocchi(&mut p, &vec![0.0002; 48_000 * 2]).is_empty());
        let suono = blocchi(&mut p, &seno(440.0, 48_000, 2, 4800, 0.2));
        assert!((4..=5).contains(&suono.len()), "{}", suono.len());
        assert!(suono.iter().all(|c| c.rate == FREQ_RETE && c.channels == 2));
        // dopo il suono solo la breve coda, poi più niente
        let dopo = blocchi(&mut p, &vec![0.0; 48_000 * 2]);
        // (più il blocco a cavallo e quello con lo strascico del filtro)
        assert!(dopo.len() <= CODA_SILENZIO as usize + 2, "{}", dopo.len());
        assert!(blocchi(&mut p, &vec![0.0; 48_000 * 2]).is_empty());
        assert!(p.avanzo.len() < FRAME_BLOCCO * 2);
    }

    #[test]
    fn canali_della_sorgente() {
        let mono = blocchi(&mut Impacchettatore::new(48_000, 1), &seno(440.0, 48_000, 1, 4800, 0.2));
        assert_eq!(mono[0].channels, 1);
        let surround = blocchi(&mut Impacchettatore::new(48_000, 8), &seno(440.0, 48_000, 8, 4800, 0.2));
        assert_eq!(surround[0].channels, 2);
        let mut out = Vec::new();
        mappa_canali(&[0.25, 0.75], 2, 6, &mut out);
        assert_eq!(out, [0.25, 0.75, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn coda_di_riproduzione() {
        let mut j = Jitter::new(48_000, 2);
        let mut out = vec![1.0; 960];
        j.estrai(&mut out);
        assert!(out.iter().all(|&s| s == 0.0));
        // sotto l'anticipo aspetta, poi parte
        j.accoda(&[0.5; 1920]);
        j.estrai(&mut out);
        assert_eq!(out[0], 0.0);
        j.accoda(&[0.5; 1920 * 3]);
        j.estrai(&mut out);
        assert_eq!(out[0], 0.5);
        // un arretrato enorme viene tagliato
        j.accoda(&vec![0.1; 48_000 * 2 * 10]);
        assert_eq!(j.coda.len(), j.campioni(80));
        // svuotata, torna al silenzio
        for _ in 0..20 {
            j.estrai(&mut out);
        }
        assert!(out.iter().all(|&s| s == 0.0) && j.coda.is_empty());
        // un suono più corto dell'anticipo esce comunque
        j.accoda(&[0.5; 960]);
        let uscito = (0..20).any(|_| {
            j.estrai(&mut out);
            out[0] == 0.5
        });
        assert!(uscito);
    }

    /// Manda `secondi` di tono a basso volume al Player, al ritmo reale.
    fn suona(player: &Player, secondi: usize) {
        let tono = i16s(&seno(440.0, FREQ_RETE, 2, FREQ_RETE as usize * secondi, 0.03));
        let inizio = Instant::now();
        for (i, b) in tono.chunks(FRAME_BLOCCO * 2).enumerate() {
            player.push(FREQ_RETE, 2, &encode_adpcm(b, 2));
            let prossimo = inizio + Duration::from_millis(20 * (i as u64 + 1));
            thread::sleep(prossimo.saturating_duration_since(Instant::now()));
        }
    }

    #[test]
    #[ignore = "usa la scheda audio"]
    fn loopback_dal_vivo() {
        assert!(available(), "nessuna sorgente di loopback");
        let (tx, rx) = mpsc::channel();
        let cattura = Capture::start(move |c| drop(tx.send(c))).expect("cattura non avviata");
        thread::sleep(Duration::from_secs(2));
        let prima: Vec<Chunk> = rx.try_iter().collect();
        let player = Player::new().expect("riproduzione non avviata");
        // blocchi non validi: ignorati senza danni
        player.push(0, 2, &[0; 64]);
        player.push(1, 2, &[0; 64]);
        player.push(FREQ_RETE, 9, &[0; 64]);
        player.push(FREQ_RETE, 2, &vec![0; 10_000_000]);
        suona(&player, 1);
        thread::sleep(Duration::from_millis(600));
        let dopo: Vec<Chunk> = rx.try_iter().collect();
        eprintln!("blocchi in 2 s di attesa: {}; con il tono di 1 s: {}", prima.len(), dopo.len());
        assert!(dopo.len() >= 40, "tono non catturato");

        let canali = dopo[0].channels;
        let sinistra: Vec<f32> = dopo
            .iter()
            .flat_map(|c| decode_adpcm(&c.data, canali))
            .step_by(canali as usize)
            .map(|s| s as f32 / 32768.0)
            .collect();
        // a finestre di 20 ms, così le eventuali interruzioni non annullano la somma
        let livelli: Vec<f32> =
            sinistra.as_chunks::<FRAME_BLOCCO>().0.iter().map(|b| componente(b, 440.0, FREQ_RETE)).collect();
        let picco = livelli.iter().fold(0.0f32, |a, &b| a.max(b));
        let piene = livelli.iter().filter(|&&l| l > picco * 0.8).count();
        eprintln!("canali {canali}, 440 Hz: picco {picco:.4}, finestre piene {piene}/{}", livelli.len());
        assert!(picco > 0.003 && piene >= 40, "440 Hz assente o a tratti");

        // dopo il drop non arriva più nulla e il thread si chiude
        drop(cattura);
        let fine = loop {
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(_) => {}
                Err(e) => break e,
            }
        };
        assert_eq!(fine, RecvTimeoutError::Disconnected);
    }

    #[test]
    #[ignore = "usa la scheda audio"]
    fn avvii_ripetuti_e_insieme() {
        for _ in 0..20 {
            assert!(Capture::start(|_| {}).is_some());
            assert!(Player::new().is_some());
        }
        let insieme: Vec<_> =
            (0..4).map(|_| thread::spawn(|| (Capture::start(|_| {}), Player::new()))).collect();
        for t in insieme {
            let (c, p) = t.join().unwrap();
            assert!(c.is_some() && p.is_some());
        }
        // Capture e Player si possono spostare tra thread e condividere
        fn condivisibile<T: Send + Sync>() {}
        condivisibile::<Capture>();
        condivisibile::<Player>();
    }
}
