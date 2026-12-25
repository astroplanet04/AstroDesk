//! Caratteri della tastiera virtuale -> tasti del PC (codici di scansione set 1).

use astrodesk::input::keys::{from_egui, Scan, ALT, SHIFT};
use eframe::egui::Key;

pub const INVIO: Scan = (0x1C, false);
pub const CANCELLA: Scan = (0x0E, false);
pub const TAB: Scan = (0x0F, false);
pub const ESC: Scan = (0x01, false);
pub const WIN: Scan = (0x5B, true);
pub const CANC: Scan = (0x53, true);

/// Tastierino numerico: le cifre da 0 a 9.
const TASTIERINO: [u16; 10] = [0x52, 0x4F, 0x50, 0x51, 0x4B, 0x4C, 0x4D, 0x47, 0x48, 0x49];

/// Tasto e maiuscole su una tastiera americana.
fn americana(c: char) -> Option<(Scan, bool)> {
    const NORMALI: &str = "`1234567890-=[]\\;',./";
    const MAIUSCOLI: &str = "~!@#$%^&*()_+{}|:\"<>?";
    match c {
        ' ' => return Some(((0x39, false), false)),
        '\n' => return Some((INVIO, false)),
        '\t' => return Some((TAB, false)),
        _ => {}
    }
    if c.is_ascii_alphabetic() {
        let tasto = Key::from_name(c.to_ascii_uppercase().encode_utf8(&mut [0; 4]))?;
        return Some((from_egui(tasto)?, c.is_ascii_uppercase()));
    }
    let (i, shift) = match NORMALI.find(c) {
        Some(i) => (i, false),
        None => (MAIUSCOLI.find(c)?, true),
    };
    // Stessa riga, stessi tasti: ` 1..0 - = [ ] \ ; ' , . /
    const CODICI: [u16; 21] = [
        0x29, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x1A, 0x1B, 0x2B, 0x27,
        0x28, 0x33, 0x34, 0x35,
    ];
    Some(((CODICI[i], false), shift))
}

/// Codice Windows-1252 del carattere, per Alt + tastierino.
fn cp1252(c: char) -> Option<u8> {
    Some(match c {
        ' '..='~' | '\u{A0}'..='\u{FF}' => c as u8,
        '€' => 128,
        '‚' => 130,
        '„' => 132,
        '…' => 133,
        '‘' => 145,
        '’' => 146,
        '“' => 147,
        '”' => 148,
        '•' => 149,
        '–' => 150,
        '—' => 151,
        '™' => 153,
        _ => return None,
    })
}

/// Pressioni e rilasci che scrivono `c` sul PC remoto. `scorciatoia` = c'è già un modificatore
/// tenuto giù (Ctrl, Alt, Win): serve il tasto vero. None se il carattere non si può scrivere.
pub fn scrivi(c: char, windows: bool, scorciatoia: bool) -> Option<Vec<(Scan, bool)>> {
    // Questi tasti stanno nello stesso posto su quasi tutte le tastiere europee
    let sicuro = c.is_ascii_alphanumeric() || " \n\t,.".contains(c);
    if windows && !sicuro && !scorciatoia {
        // Alt+0nnn scrive il carattere giusto qualunque sia la tastiera impostata sul PC
        let codice = cp1252(c)? as usize;
        let mut out = vec![(ALT, true)];
        for cifra in [0, codice / 100, codice / 10 % 10, codice % 10] {
            let tasto = (TASTIERINO[cifra], false);
            out.extend([(tasto, true), (tasto, false)]);
        }
        out.push((ALT, false));
        return Some(out);
    }
    let (tasto, shift) = americana(c)?;
    Some(if shift {
        vec![(SHIFT, true), (tasto, true), (tasto, false), (SHIFT, false)]
    } else {
        vec![(tasto, true), (tasto, false)]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caratteri() {
        assert_eq!(scrivi('a', true, false), Some(vec![((0x1E, false), true), ((0x1E, false), false)]));
        let maiuscola = scrivi('A', true, false).unwrap();
        assert_eq!((maiuscola[0], maiuscola[1]), ((SHIFT, true), ((0x1E, false), true)));
        // '@' = Alt+0064 su Windows, Maiusc+2 altrove o in una scorciatoia
        let giu: Vec<u16> =
            scrivi('@', true, false).unwrap().iter().filter(|k| k.1).map(|k| k.0 .0).collect();
        assert_eq!(giu, [0x38, 0x52, 0x52, 0x4D, 0x4B]);
        assert_eq!(scrivi('@', false, false).unwrap()[1], ((0x03, false), true));
        assert_eq!(scrivi('/', true, true).unwrap()[0], ((0x35, false), true));
        assert!(scrivi('è', true, false).is_some());
        assert!(scrivi('è', false, false).is_none());
        assert!(scrivi('😀', true, false).is_none());
    }

    #[test]
    fn ogni_carattere_ascii_si_scrive_e_nulla_resta_premuto() {
        for c in (' '..='~').chain(['\n', '\t']) {
            for (windows, scorciatoia) in [(true, false), (false, false), (true, true)] {
                let mut premuti = std::collections::HashSet::new();
                for (tasto, giu) in scrivi(c, windows, scorciatoia).unwrap_or_else(|| panic!("{c:?}")) {
                    assert!(if giu { premuti.insert(tasto) } else { premuti.remove(&tasto) }, "{c:?}");
                }
                assert!(premuti.is_empty(), "{c:?}");
            }
        }
    }
}
