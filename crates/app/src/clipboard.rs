//! Appunti di sistema, un accesso alla volta in tutto il processo.
//!
//! Host e viewer possono lavorare insieme nello stesso processo (si controlla un PC mentre il
//! proprio è controllato, e nei test). Su Windows due thread che aprono gli appunti nello stesso
//! momento rovinano la memoria: uno legge con `GlobalSize` un handle che l'altro ha appena fatto
//! liberare scrivendo (visto con gdb dentro arboard/clipboard-win, STATUS_HEAP_CORRUPTION).

use std::sync::Mutex;

static LOCK: Mutex<()> = Mutex::new(());

/// Testo negli appunti; None se non c'è testo o gli appunti non sono disponibili.
pub fn get() -> Option<String> {
    let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    arboard::Clipboard::new().ok()?.get_text().ok()
}

/// Mette il testo negli appunti. False se non è stato possibile.
pub fn set(text: String) -> bool {
    let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    arboard::Clipboard::new().and_then(|mut c| c.set_text(text)).is_ok()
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
