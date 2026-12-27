//! Appunti di sistema, un accesso alla volta in tutto il processo.
//!
//! Host e viewer possono lavorare insieme nello stesso processo (si controlla un PC mentre il
//! proprio è controllato, e nei test). Su Windows due thread che aprono gli appunti nello stesso
//! momento rovinano la memoria: uno legge con `GlobalSize` un handle che l'altro ha appena fatto
//! liberare scrivendo (visto con gdb dentro arboard/clipboard-win, STATUS_HEAP_CORRUPTION).

//!
//! Un solo `Clipboard` per tutto il processo, mai chiuso: su Linux (X11, Wayland) il testo copiato
//! resta disponibile solo finché vive l'oggetto che l'ha scritto, se non c'è un gestore degli appunti.

use std::sync::Mutex;

static CLIP: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

/// Esegue `f` sugli appunti condivisi, creandoli al primo uso (o di nuovo se la creazione era fallita).
fn with<T>(f: impl FnOnce(&mut arboard::Clipboard) -> Option<T>) -> Option<T> {
    let mut clip = CLIP.lock().unwrap_or_else(|e| e.into_inner());
    if clip.is_none() {
        *clip = arboard::Clipboard::new().ok();
    }
    f(clip.as_mut()?)
}

/// Testo negli appunti; None se non c'è testo o gli appunti non sono disponibili.
pub fn get() -> Option<String> {
    with(|c| c.get_text().ok())
}

/// Mette il testo negli appunti. False se non è stato possibile.
pub fn set(text: String) -> bool {
    with(|c| c.set_text(text).ok()).is_some()
}

#[cfg(test)]
mod tests {
    /// Molti thread che leggono e scrivono insieme: senza il blocco su Windows il processo moriva.
    #[test]
    #[ignore = "usa gli appunti veri di chi sta lavorando al PC"]
    fn accessi_contemporanei() {
        let workers: Vec<_> = (0..4)
            .map(|k| {
                std::thread::spawn(move || {
                    for i in 0..200 {
                        if (i + k) % 2 == 0 {
                            super::set(format!("prova {k} {i}"));
                        } else {
                            let _ = super::get();
                        }
                    }
                })
            })
            .collect();
        for w in workers {
            w.join().unwrap();
        }
    }
}
