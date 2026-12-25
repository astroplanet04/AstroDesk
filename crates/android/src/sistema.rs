//! Ponte con Android: tastiera virtuale, schermo intero, margini. Altrove tiene solo lo stato.

use eframe::egui;
use std::sync::{Mutex, MutexGuard};

/// Quello che arriva dalla tastiera virtuale.
#[derive(Clone, Debug, PartialEq)]
pub enum Ingresso {
    Testo(String),
    /// quanti caratteri cancellare
    Cancella(u32),
    /// pulsante o gesto Indietro del telefono
    Indietro,
}

/// Bordi coperti (barre di sistema, fotocamera, tastiera), in pixel fisici.
#[derive(Clone, Copy, Default, Debug)]
pub struct Margini {
    pub sinistra: f32,
    pub sopra: f32,
    pub destra: f32,
    pub sotto: f32,
    /// la tastiera virtuale è visibile
    pub tastiera: bool,
}

#[derive(Default)]
struct Stato {
    coda: Vec<Ingresso>,
    margini: Margini,
    ctx: Option<egui::Context>,
}

static STATO: Mutex<Option<Stato>> = Mutex::new(None);

fn stato() -> MutexGuard<'static, Option<Stato>> {
    let mut s = STATO.lock().unwrap_or_else(|e| e.into_inner());
    s.get_or_insert_with(Stato::default);
    s
}

/// Contesto da svegliare quando arriva qualcosa.
pub fn collega(ctx: &egui::Context) {
    stato().as_mut().unwrap().ctx = Some(ctx.clone());
}

fn cambia(f: impl FnOnce(&mut Stato)) {
    let mut guardia = stato();
    let s = guardia.as_mut().unwrap();
    f(s);
    let ctx = s.ctx.clone();
    // Il risveglio va fatto senza il blocco: egui ha i suoi
    drop(guardia);
    if let Some(ctx) = ctx {
        ctx.request_repaint();
    }
}

pub fn arrivato(i: Ingresso) {
    cambia(|s| s.coda.push(i));
}

pub fn imposta_margini(m: Margini) {
    cambia(|s| s.margini = m);
}

pub fn prendi() -> Vec<Ingresso> {
    std::mem::take(&mut stato().as_mut().unwrap().coda)
}

pub fn margini() -> Margini {
    stato().as_ref().unwrap().margini
}

#[cfg(target_os = "android")]
pub use android::*;

#[cfg(target_os = "android")]
mod android {
    use super::*;
    use eframe::egui_winit::winit::platform::android::activity::AndroidApp;
    use jni::objects::{JClass, JObject, JString, JValue};
    use jni::sys::{jboolean, jint};
    use jni::{JNIEnv, JavaVM};
    use std::sync::OnceLock;

    static APP: OnceLock<AndroidApp> = OnceLock::new();

    /// Esegue `f` con l'activity. Le eccezioni Java non devono restare in sospeso.
    fn con_activity<T>(f: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<T>) -> Option<T> {
        let app = APP.get()?;
        // SAFETY: i due puntatori valgono finché vive `AndroidApp`, che resta in APP
        let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }.ok()?;
        let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
        let mut env = vm.attach_current_thread().ok()?;
        let esito = env.with_local_frame(8, |env| f(env, &activity));
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        esito.ok()
    }

    pub fn avvia(app: &AndroidApp) {
        let _ = APP.set(app.clone());
        let modello = con_activity(|env, _| {
            let campo = env.get_static_field("android/os/Build", "MODEL", "Ljava/lang/String;")?.l()?;
            Ok(env.get_string(&JString::from(campo))?.into())
        });
        astrodesk::net::set_device_name(modello.unwrap_or_else(|| "Android".into()));
    }

    fn chiama(metodo: &str, valore: bool) {
        con_activity(|env, a| env.call_method(a, metodo, "(Z)V", &[JValue::Bool(valore as u8)]).map(|_| ()));
    }

    /// Mostra o nasconde la tastiera virtuale.
    pub fn tastiera(mostra: bool) {
        chiama("tastiera", mostra);
    }

    /// Durante la sessione: schermo intero e sempre acceso.
    pub fn schermo_intero(attivo: bool) {
        chiama("schermoIntero", attivo);
    }

    /// Torna alla schermata del telefono senza chiudere l'app.
    pub fn in_secondo_piano() {
        con_activity(|env, a| env.call_method(a, "moveTaskToBack", "(Z)Z", &[JValue::Bool(1)]).map(|_| ()));
    }

    // ---- Chiamate da MainActivity.java: i nomi devono corrispondere ----

    #[no_mangle]
    extern "system" fn Java_io_github_astroplanet04_astrodesk_MainActivity_testo(
        mut env: JNIEnv,
        _: JClass,
        testo: JString,
    ) {
        if let Ok(t) = env.get_string(&testo) {
            arrivato(Ingresso::Testo(t.into()));
        }
    }

    #[no_mangle]
    extern "system" fn Java_io_github_astroplanet04_astrodesk_MainActivity_cancella(
        _: JNIEnv,
        _: JClass,
        quanti: jint,
    ) {
        arrivato(Ingresso::Cancella(quanti.clamp(0, 1000) as u32));
    }

    #[no_mangle]
    extern "system" fn Java_io_github_astroplanet04_astrodesk_MainActivity_indietro(_: JNIEnv, _: JClass) {
        arrivato(Ingresso::Indietro);
    }

    #[no_mangle]
    extern "system" fn Java_io_github_astroplanet04_astrodesk_MainActivity_margini(
        _: JNIEnv,
        _: JClass,
        sinistra: jint,
        sopra: jint,
        destra: jint,
        sotto: jint,
        tastiera: jboolean,
    ) {
        imposta_margini(Margini {
            sinistra: sinistra as f32,
            sopra: sopra as f32,
            destra: destra as f32,
            sotto: sotto as f32,
            tastiera: tastiera != 0,
        });
    }
}

#[cfg(not(target_os = "android"))]
pub fn tastiera(mostra: bool) {
    cambia(|s| s.margini.tastiera = mostra);
}

#[cfg(not(target_os = "android"))]
pub fn schermo_intero(_attivo: bool) {}

#[cfg(not(target_os = "android"))]
pub fn in_secondo_piano() {}
