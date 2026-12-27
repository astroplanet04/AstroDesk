//! Codifica H.264 con la scheda video (NVIDIA NVENC, AMD AMF, Intel Quick Sync) attraverso
//! Media Foundation. La CPU fa solo la conversione in YUV: anche con un gioco aperto la codifica
//! resta sui pochi millisecondi del chip video invece di contendersi i core.
//!
//! Gli encoder hardware di Media Foundation sono asincroni: chiedono un fotogramma con un evento
//! (`METransformNeedInput`) e avvisano quando il risultato è pronto (`METransformHaveOutput`).
//! Qui si usano in modo sincrono: un fotogramma dentro, si aspetta il suo risultato.

use ::windows::core::Interface;
use ::windows::Win32::Media::MediaFoundation::*;
use ::windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use ::windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_UI4};
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Nessun encoder hardware utilizzabile su questo PC: inutile riprovare a ogni cambio di risoluzione.
static UNAVAILABLE: AtomicBool = AtomicBool::new(false);

/// Attesa massima di un evento dell'encoder: in bassa latenza ne bastano pochi millisecondi.
const WAIT: Duration = Duration::from_millis(150);

pub struct HwEncoder {
    transform: IMFTransform,
    events: IMFMediaEventGenerator,
    codec: Option<ICodecAPI>,
    input_id: u32,
    output_id: u32,
    /// L'encoder alloca da sé i campioni di uscita? Se no servono di questa dimensione.
    provides_samples: bool,
    output_size: u32,
    w: usize,
    h: usize,
    fps: u32,
    /// Richieste di fotogrammi e risultati pronti, segnalati dagli eventi e non ancora usati.
    need: u32,
    have: u32,
    /// SPS e PPS dell'uscita, da mettere davanti ai keyframe che non li hanno.
    header: Vec<u8>,
    pub name: String,
}

// Gli encoder hardware sono "free threaded" (COM multithread): basta usarli uno alla volta.
unsafe impl Send for HwEncoder {}

impl HwEncoder {
    /// None se il PC non ha un encoder H.264 hardware o nessuno accetta questi parametri.
    pub fn new(w: usize, h: usize, kbps: u32, fps: u32) -> Option<Self> {
        if UNAVAILABLE.load(Ordering::Relaxed) || std::env::var_os("ADSK_SOFT_ENCODER").is_some() {
            return None;
        }
        unsafe {
            // Già inizializzato in altro modo sul thread: gli encoder funzionano lo stesso
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_LITE).ok()?;
            let list = enumerate();
            if list.is_empty() {
                UNAVAILABLE.store(true, Ordering::Relaxed);
                return None;
            }
            list.into_iter().find_map(|a| Self::open(&a, w, h, kbps, fps).ok())
        }
    }

    unsafe fn open(
        activate: &IMFActivate,
        w: usize,
        h: usize,
        kbps: u32,
        fps: u32,
    ) -> ::windows::core::Result<Self> {
        unsafe {
            let name = friendly_name(activate);
            let transform: IMFTransform = activate.ActivateObject()?;
            let attributes = transform.GetAttributes()?;
            if attributes.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) == 0 {
                return Err(MF_E_NOTACCEPTING.into());
            }
            attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
            // Se l'encoder non elenca i flussi, sono 0 e 0
            let (mut input, mut output) = ([0u32], [0u32]);
            let (input_id, output_id) = match transform.GetStreamIDs(&mut input, &mut output) {
                Ok(()) => (input[0], output[0]),
                Err(_) => (0, 0),
            };
            let codec = transform.cast::<ICodecAPI>().ok();
            let size = ((w as u64) << 32) | h as u64;
            let rate = ((fps as u64) << 32) | 1;
            // Prima l'uscita, poi l'ingresso: è l'ordine che gli encoder si aspettano
            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, kbps.saturating_mul(1000))?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            out.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            // Profilo base: niente fotogrammi B né CABAC, quello che il decoder OpenH264 legge sempre
            let mut set = Err(MF_E_NOTACCEPTING.into());
            for profile in [eAVEncH264VProfile_ConstrainedBase.0, eAVEncH264VProfile_Base.0] {
                out.SetUINT32(&MF_MT_MPEG2_PROFILE, profile as u32)?;
                set = transform.SetOutputType(output_id, &out, 0);
                if set.is_ok() {
                    break;
                }
            }
            set?;
            if let Some(c) = &codec {
                // Ognuna può mancare su qualche scheda: si tengono quelle accettate
                let _ = c.SetValue(&CODECAPI_AVLowLatencyMode, &boolean(true));
                let _ = c.SetValue(
                    &CODECAPI_AVEncCommonRateControlMode,
                    &uint(eAVEncCommonRateControlMode_CBR.0 as u32),
                );
                let _ = c.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &uint(kbps.saturating_mul(1000)));
                let _ = c.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &uint(0));
                let _ = c.SetValue(&CODECAPI_AVEncH264CABACEnable, &boolean(false));
                // Keyframe solo a richiesta (vedi `KEY_EVERY` in video.rs)
                let _ = c.SetValue(&CODECAPI_AVEncMPVGOPSize, &uint(fps.saturating_mul(120)));
                // 0 = velocità, 100 = qualità: in mezzo, la scheda video regge comunque i 60 fps
                let _ = c.SetValue(&CODECAPI_AVEncCommonQualityVsSpeed, &uint(50));
            }
            let inp = MFCreateMediaType()?;
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            inp.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            inp.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            inp.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            inp.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
            inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            transform.SetInputType(input_id, &inp, 0)?;
            let info = transform.GetOutputStreamInfo(output_id)?;
            let provides_samples = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            let events: IMFMediaEventGenerator = transform.cast()?;
            transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            let mut encoder = Self {
                transform,
                events,
                codec,
                input_id,
                output_id,
                provides_samples,
                output_size: info.cbSize.max((w * h) as u32),
                w,
                h,
                fps: fps.max(1),
                need: 0,
                have: 0,
                header: Vec::new(),
                name,
            };
            encoder.read_header();
            Ok(encoder)
        }
    }

    /// Codifica un fotogramma I420. Dati Annex B e true se è un keyframe; None se l'encoder non
    /// risponde (chi chiama torna a OpenH264).
    pub fn encode(
        &mut self,
        y: &[u8],
        u: &[u8],
        v: &[u8],
        force_key: bool,
        time: Duration,
    ) -> Option<(Vec<u8>, bool)> {
        unsafe {
            let sample = self.nv12_sample(y, u, v, time).ok()?;
            if force_key {
                if let Some(c) = &self.codec {
                    let _ = c.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &uint(1));
                }
            }
            self.wait(|e| e.need > 0)?;
            match self.transform.ProcessInput(self.input_id, &sample, 0) {
                Ok(()) => self.need -= 1,
                Err(e) if e.code() == MF_E_NOTACCEPTING => {}
                Err(_) => return None,
            }
            self.wait(|e| e.have > 0)?;
            let mut out = Vec::new();
            let mut key = false;
            while self.have > 0 {
                self.have -= 1;
                let (data, k) = self.output()?;
                out.extend_from_slice(&data);
                key |= k;
            }
            if key && !has_sps(&out) && !self.header.is_empty() {
                out.splice(0..0, self.header.iter().copied());
            }
            (!out.is_empty()).then_some((out, key))
        }
    }

    /// Cambia il bitrate senza fermare il video. False se l'encoder non lo permette.
    pub fn set_bitrate(&mut self, kbps: u32) -> bool {
        let Some(c) = &self.codec else { return false };
        unsafe { c.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &uint(kbps.saturating_mul(1000))).is_ok() }
    }

    /// Legge gli eventi finché `ready` è vero o passa `WAIT`. None su errore o attesa scaduta.
    fn wait(&mut self, ready: impl Fn(&Self) -> bool) -> Option<()> {
        let end = Instant::now() + WAIT;
        loop {
            while let Ok(event) = unsafe { self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                let kind = MF_EVENT_TYPE(unsafe { event.GetType() }.ok()? as i32);
                if kind == METransformNeedInput {
                    self.need += 1;
                } else if kind == METransformHaveOutput {
                    self.have += 1;
                } else if kind == MEError {
                    return None;
                }
            }
            if ready(self) {
                return Some(());
            }
            if Instant::now() >= end {
                return None;
            }
            // Su Windows il sonno breve usa un timer ad alta risoluzione
            std::thread::sleep(Duration::from_micros(250));
        }
    }

    unsafe fn nv12_sample(
        &self,
        y: &[u8],
        u: &[u8],
        v: &[u8],
        time: Duration,
    ) -> ::windows::core::Result<IMFSample> {
        unsafe {
            let (w, h) = (self.w, self.h);
            let len = w * h * 3 / 2;
            let buffer = MFCreateMemoryBuffer(len as u32)?;
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            let dst = std::slice::from_raw_parts_mut(data, len);
            let (luma, chroma) = dst.split_at_mut(w * h);
            luma.copy_from_slice(&y[..w * h]);
            // NV12: U e V alternati nello stesso piano
            for (pair, (&cu, &cv)) in chroma.as_chunks_mut::<2>().0.iter_mut().zip(u.iter().zip(v)) {
                pair[0] = cu;
                pair[1] = cv;
            }
            buffer.Unlock()?;
            buffer.SetCurrentLength(len as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            // Tempi in unità da 100 ns
            sample.SetSampleTime((time.as_nanos() / 100) as i64)?;
            sample.SetSampleDuration(10_000_000 / self.fps as i64)?;
            Ok(sample)
        }
    }

    /// Ritira un risultato pronto.
    unsafe fn output(&mut self) -> Option<(Vec<u8>, bool)> {
        unsafe {
            loop {
                let provided = if self.provides_samples {
                    None
                } else {
                    let s = MFCreateSample().ok()?;
                    s.AddBuffer(&MFCreateMemoryBuffer(self.output_size).ok()?).ok()?;
                    Some(s)
                };
                let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: self.output_id,
                    pSample: ManuallyDrop::new(provided),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }];
                let mut status = 0;
                let result = self.transform.ProcessOutput(0, &mut buffers, &mut status);
                let sample = ManuallyDrop::take(&mut buffers[0].pSample);
                drop(ManuallyDrop::take(&mut buffers[0].pEvents));
                match result {
                    Ok(()) => {}
                    // L'encoder ha fissato i dettagli dell'uscita: si conferma il tipo e si riprova
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        let t = self.transform.GetOutputAvailableType(self.output_id, 0).ok()?;
                        self.transform.SetOutputType(self.output_id, &t, 0).ok()?;
                        self.read_header();
                        continue;
                    }
                    Err(_) => return None,
                }
                let sample = sample?;
                let key = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
                let buffer = sample.ConvertToContiguousBuffer().ok()?;
                let (mut ptr, mut len) = (std::ptr::null_mut(), 0u32);
                buffer.Lock(&mut ptr, None, Some(&mut len)).ok()?;
                let data = std::slice::from_raw_parts(ptr, len as usize).to_vec();
                let _ = buffer.Unlock();
                if self.header.is_empty() {
                    self.read_header();
                }
                return Some((data, key));
            }
        }
    }

    /// SPS e PPS dal tipo di uscita, quando l'encoder li espone.
    fn read_header(&mut self) {
        unsafe {
            let Ok(t) = self.transform.GetOutputCurrentType(self.output_id) else { return };
            let Ok(size) = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) else { return };
            let mut blob = vec![0u8; size as usize];
            if t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut blob, None).is_ok() {
                self.header = blob;
            }
        }
    }
}

impl Drop for HwEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
            let _ = MFShutdown();
        }
    }
}

/// Encoder H.264 hardware da NV12, nell'ordine consigliato da Windows.
unsafe fn enumerate() -> Vec<IMFActivate> {
    unsafe {
        let input =
            MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
        let output =
            MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
        let (mut list, mut count) = (std::ptr::null_mut(), 0u32);
        let flags = MFT_ENUM_FLAG(MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0);
        if MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(&input), Some(&output), &mut list, &mut count)
            .is_err()
            || list.is_null()
        {
            return Vec::new();
        }
        // L'array è di Windows: si prendono gli oggetti e si libera solo la memoria dell'array
        let items = std::slice::from_raw_parts_mut(list, count as usize);
        let found = items.iter_mut().filter_map(Option::take).collect();
        CoTaskMemFree(Some(list as *const _));
        found
    }
}

unsafe fn friendly_name(activate: &IMFActivate) -> String {
    unsafe {
        let (mut text, mut len) = (::windows::core::PWSTR::null(), 0u32);
        if activate.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut text, &mut len).is_err() {
            return "H.264 hardware".into();
        }
        let name = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0 as *const _));
        name
    }
}

/// Inizia con una NAL SPS (tipo 7) da qualche parte nei dati Annex B?
fn has_sps(data: &[u8]) -> bool {
    data.windows(4).any(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == 7)
}

fn uint(value: u32) -> VARIANT {
    let mut v = VARIANT::default();
    unsafe {
        let inner = &mut *v.Anonymous.Anonymous;
        inner.vt = VT_UI4;
        inner.Anonymous.ulVal = value;
    }
    v
}

fn boolean(value: bool) -> VARIANT {
    let mut v = VARIANT::default();
    unsafe {
        let inner = &mut *v.Anonymous.Anonymous;
        inner.vt = VT_BOOL;
        inner.Anonymous.boolVal = value.into();
    }
    v
}
